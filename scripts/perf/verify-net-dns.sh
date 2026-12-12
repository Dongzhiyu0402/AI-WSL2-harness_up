#!/usr/bin/env bash
# verify-net-dns.sh — A 方案验收：net=shared 之后，沙箱内 DNS 与网络是否真的可用
#
# 这一轮改了两件事，必须一起验：
#   ① `--net shared` → `--share-net`（放开网络）
#   ② `/etc` 从"整目录 ro-bind"改成"tmpfs + 逐项只读 bind"，resolv.conf 用副本覆盖
#      否则宿主那个指向 /mnt 的悬空链接会跟着进沙箱，DNS 照样死。
#
# 三次运行，同一份二进制：
#   A 默认（isolated）        → 预期：resolv.conf 可读，但 getent 失败（NO_NET）
#   B --net shared            → 预期：getent 拿到 IP（这是本轮的成功判据）
#   C --net share（拼错）      → 预期：启动即报错，**不许静默当默认**
#
# 用法：
#   wsl -d Ubuntu-24.04 -- bash /mnt/c/Users/20713/WorkBuddy/2026-12-05-14-05-48/wslbridge/scripts/perf/verify-net-dns.sh

set -uo pipefail
REPO="/mnt/c/Users/20713/WorkBuddy/2026-12-05-14-05-48/wslbridge"
BIN="$REPO/target/release/wslbridge"
line() { printf '\n===== %s =====\n' "$*"; }
send() { printf '%s\n' "$2" | "$BIN" --stdio $1 2>&1; }

[ -x "$BIN" ] || { echo "缺少 $BIN，先 cargo build --release -p wslbridge"; exit 2; }
echo "binary = $BIN"
echo "built  = $(stat -c '%y' "$BIN")"

# head -3 会截在 WSL 的注释里，看不到 nameserver —— 直接把全文打出来，
# 并单独打一份字节数：判据是"非空 + 含 nameserver"。
RESOLV='{"jsonrpc":"2.0","id":1,"method":"exec","params":{"argv":["sh","-c","cat /etc/resolv.conf; echo ---; wc -c < /etc/resolv.conf"]}}'
DNS='{"jsonrpc":"2.0","id":2,"method":"exec","params":{"argv":["getent","hosts","example.com"]}}'

line "A 默认 isolated：resolv.conf 应可读，网络应不可用"
A1="$(send "" "$RESOLV")"; printf '%s\n' "$A1"
A2="$(send "" "$DNS")";    printf '%s\n' "$A2"

line "B --net shared：DNS 应能解析"
B1="$(send "--net shared" "$RESOLV")"; printf '%s\n' "$B1"
B2="$(send "--net shared" "$DNS")";    printf '%s\n' "$B2"

line "C 拼错的 --net：必须报错，不许静默"
C="$(printf '' | "$BIN" --stdio --net share 2>&1)"; printf '%s\n' "$C"

line "判定"
verdict() { printf '  %-34s %s\n' "$1" "$2"; }

# A1/B1：resolv.conf 在沙箱内可读（内容里有 nameserver 之类）
if printf '%s' "$A1" | grep -qi 'nameserver'; then
  verdict "A resolv.conf 可读（isolated）" "PASS"
else
  verdict "A resolv.conf 可读（isolated）" "FAIL（/etc 清单没进沙箱）"
fi

# A2：isolated 下解析必须失败
if printf '%s' "$A2" | grep -q '"exit_code":0'; then
  verdict "A getent 失败（isolated 预期）" "FAIL —— 隔离没生效？"
else
  verdict "A getent 失败（isolated 预期）" "PASS"
fi

# B1：shared 下 resolv.conf 仍可读
if printf '%s' "$B1" | grep -qi 'nameserver'; then
  verdict "B resolv.conf 可读（shared）" "PASS"
else
  verdict "B resolv.conf 可读（shared）" "FAIL"
fi

# B2：**本轮的核心成功判据** —— shared 下 getent 必须拿到地址
if printf '%s' "$B2" | grep -q '"exit_code":0' && printf '%s' "$B2" | grep -qE '([0-9]{1,3}\.){3}[0-9]{1,3}|([0-9a-f]{0,4}:){2,}'; then
  verdict "B DNS 解析成功（shared）" "PASS —— A 方案成立"
else
  verdict "B DNS 解析成功（shared）" "FAIL（看上面 stderr 归因）"
fi

# C：拼错必须报错
if printf '%s' "$C" | grep -q "isolated|shared"; then
  verdict "C 拼错 --net 报错" "PASS"
else
  verdict "C 拼错 --net 报错" "FAIL —— 拼错被静默接受了"
fi

echo
echo "若 B 的 DNS 仍失败，先看 A1/B1 里 resolv.conf 的内容："
echo "  · 空或 No such file → /etc 清单没覆盖到，查 etc.rs 的 CURATED 与 canonicalize 分支"
echo "  · 有 nameserver 但解析失败 → 查 --share-net 是否真的发出（hello.sandbox.net 应为 shared）"
