#!/usr/bin/env bash
# verify-t0.sh — 独立验证 T0 的 2.5ms 是不是真的
#
# 为什么需要这个脚本：
#   T0 报出的 p50 = 2.507ms 快得可疑。`a10_pass=true` 只证明「启动时 A10 跑过一次是好的」，
#   不能证明 bench 的 200 次 exec 每次都真的过了 bwrap，也不能证明计时器测的是子进程真实耗时。
#   所以这里绕开 bench，直接用协议跑三条对照实验。
#
# 用法（在 Windows 侧，纯 ASCII 路径，无嵌套引号）：
#   wsl -d Ubuntu-24.04 -- bash /mnt/c/Users/20713/WorkBuddy/2026-12-05-14-05-48/wslbridge/scripts/perf/verify-t0.sh
#
# 会打印四段：A 沙箱身份 / B 计时是否随工作量 / C 非 0 退出 / D 判定汇总。
# 全部原始输出照抄回来即可，不要润色。

set -uo pipefail
REPO="/mnt/c/Users/20713/WorkBuddy/2026-12-05-14-05-48/wslbridge"
BIN="$REPO/target/release/wslbridge"

line() { printf '\n===== %s =====\n' "$*"; }

if [ ! -x "$BIN" ]; then
  echo "找不到可执行文件：$BIN"
  echo "先在 $REPO 跑：cargo build --release -p wslbridge"
  exit 2
fi

echo "binary = $BIN"
echo "built  = $(stat -c '%y' "$BIN")"

# 发一帧，取回显（stdout 是协议流；stderr 是日志，一并收下便于排查）
send() {
  printf '%s\n' "$1" | "$BIN" 2>&1
}

line "A 沙箱是否真的建起来了"
HOST_PIDNS="$(readlink /proc/self/ns/pid)"
echo "宿主 pid ns = $HOST_PIDNS"
A_OUT="$(send '{"jsonrpc":"2.0","id":1,"method":"exec","params":{"argv":["sh","-c","cat /proc/self/uid_map; echo ---; readlink /proc/self/ns/pid; readlink /proc/self/ns/user; echo ---; ls /mnt 2>&1 | head -3"]}}')"
printf '%s\n' "$A_OUT"

# 从回显里抽沙箱内的 pid ns（形如 pid:[4026532xxx]）
IN_PIDNS="$(printf '%s' "$A_OUT" | grep -oE 'pid:\[[0-9]+\]' | head -1)"

line "B 计时器是否跟着工作量走"
B1="$(send '{"jsonrpc":"2.0","id":2,"method":"exec","params":{"argv":["sh","-c","sleep 0.05"]}}')"
printf '%s\n' "$B1"
B2="$(send '{"jsonrpc":"2.0","id":3,"method":"exec","params":{"argv":["sh","-c","sleep 0.2"]}}')"
printf '%s\n' "$B2"

line "C 非 0 退出是否被误包装成 error"
C1="$(send '{"jsonrpc":"2.0","id":4,"method":"exec","params":{"argv":["sh","-c","exit 7"]}}')"
printf '%s\n' "$C1"
C2="$(send '{"jsonrpc":"2.0","id":5,"method":"exec","params":{"argv":["definitely-not-a-command"]}}')"
printf '%s\n' "$C2"

line "E bwrap 来源：第②级私有副本到底是什么"

# 为什么要这一段：bench 报 bwrap_path=/usr/bin/bwrap 但 resolved_by=distro-default。
# 若 /usr/lib/wslbridge/bwrap 是指向 /usr/bin/bwrap 的符号链接，则「先选级别、后 realpath」
# 会让两个字段各自对、合起来读像自相矛盾；若它是独立副本或硬链接，则是实现问题。
# 这三种情况只能靠 inode / link count / readlink 区分，UNC 读不出来。
echo "-- ls -l --"
ls -l /usr/lib/wslbridge/ 2>&1
ls -l /usr/bin/bwrap 2>&1
echo "-- readlink -f --"
readlink -f /usr/lib/wslbridge/bwrap 2>&1 || echo "(不存在)"
echo "-- inode / 硬链接数 --"
stat -c '%i %h %s %n' /usr/lib/wslbridge/bwrap /usr/bin/bwrap 2>&1
echo
echo "判读："
echo "  符号链接（ls 里有 ->）      → 定义问题 A：标签名与实际级别不符"
echo "  同 inode 且 h>=2（硬链接）  → 第②级只是同一份文件，仍属 A"
echo "  不同 inode 的独立副本        → 实现问题 B：选了第②级却报了 /usr/bin 的路径"

line "D 判定汇总"
verdict() { printf '  %-34s %s\n' "$1" "$2"; }

# A1: uid_map 不能是恒等映射 0 0 4294967295
if printf '%s' "$A_OUT" | grep -qE '^\s*0 0 4294967295\s*$'; then
  verdict "A1 uid_map 非恒等" "FAIL（是恒等映射 = userns 没建）"
else
  verdict "A1 uid_map 非恒等" "PASS"
fi

# A2: 沙箱内 pid ns 必须与宿主不同
if [ -n "$IN_PIDNS" ] && [ "$IN_PIDNS" != "$HOST_PIDNS" ]; then
  verdict "A2 pid ns 与宿主不同" "PASS ($IN_PIDNS vs $HOST_PIDNS)"
elif [ -z "$IN_PIDNS" ]; then
  verdict "A2 pid ns 与宿主不同" "无法判定（回显里没找到 pid:[...]）"
else
  verdict "A2 pid ns 与宿主不同" "FAIL（与宿主相同 = 没建 pid ns）"
fi

# A3: /mnt 不可见
if printf '%s' "$A_OUT" | grep -qE '^(c|d|wsl|wslg)$'; then
  verdict "A3 /mnt 不可见" "FAIL（看到了 /mnt 下的条目）"
else
  verdict "A3 /mnt 不可见" "PASS"
fi

# B: duration_ms 必须 >= 45 / >= 190
d_of() { printf '%s' "$1" | grep -oE '"duration_ms":[0-9]+' | head -1 | grep -oE '[0-9]+'; }
D1="$(d_of "$B1")"; D2="$(d_of "$B2")"
verdict "B1 sleep 0.05 → duration_ms" "${D1:-无} $([ -n "${D1:-}" ] && [ "$D1" -ge 45 ] && echo PASS || echo 'FAIL/无值')"
verdict "B2 sleep 0.2  → duration_ms" "${D2:-无} $([ -n "${D2:-}" ] && [ "$D2" -ge 190 ] && echo PASS || echo 'FAIL/无值')"

# C1: exit 7 应是结果（有 exit_code:7，且无 "error"）
if printf '%s' "$C1" | grep -q '"exit_code":7' && ! printf '%s' "$C1" | grep -q '"error"'; then
  verdict "C1 exit 7 是结果不是 error" "PASS"
else
  verdict "C1 exit 7 是结果不是 error" "FAIL"
fi

# C2: 未知命令才允许是 error
if printf '%s' "$C2" | grep -q '"error"'; then
  verdict "C2 未知命令报 error" "PASS"
else
  verdict "C2 未知命令报 error" "FAIL（没有 error 字段，可能被静默吞掉）"
fi

echo
echo "把 A/B/C 三段原始输出 + 上面这张判定表 一起贴回来即可。"
