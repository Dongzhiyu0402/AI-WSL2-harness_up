#!/usr/bin/env bash
# verify-etc.sh — 验证 04 §4.4 的 /etc 三例外是否真的生效
#
# 为什么需要单独验：这三条改的是"沙箱里能不能看到正确的 resolv.conf"，
# 单元测试只能证明决策逻辑对（符号链接要不要复制），证明不了 bwrap 那一步覆盖有没有生效。
#
# ⚠️ 一个必须先说清的边界：T0/T1 的 net 是 **isolated**（`--unshare-net`），
#    沙箱内**根本没有网络接口**。所以本脚本**不期待 DNS 能解析成功**——
#    它验的是"文件可见性"。真正联网要等 04 §4.2 的 net=shared 落地。
#
# 用法：
#   wsl -d Ubuntu-24.04 -- bash /mnt/c/Users/20713/WorkBuddy/2026-12-05-14-05-48/wslbridge/scripts/perf/verify-etc.sh

set -uo pipefail
REPO="/mnt/c/Users/20713/WorkBuddy/2026-12-05-14-05-48/wslbridge"
BIN="$REPO/target/release/wslbridge"
line() { printf '\n===== %s =====\n' "$*"; }
send() { printf '%s\n' "$1" | "$BIN" 2>&1; }

if [ ! -x "$BIN" ]; then
  echo "缺少 $BIN —— 先在 $REPO 跑：cargo build --release -p wslbridge"
  exit 2
fi
echo "binary = $BIN"
echo "built  = $(stat -c '%y' "$BIN")"

line "0 先看宿主侧的真实情况（判据的基准）"
echo "-- 宿主的 /etc/resolv.conf --"
ls -l /etc/resolv.conf 2>&1
head -3 /etc/resolv.conf 2>&1
echo "-- 宿主有没有被注入 preload --"
ls -l /etc/ld.so.preload 2>&1 || echo "(不存在，预期)"
echo "-- 本后端算出来的覆盖缓存 --"
ls -l "$HOME/.cache/wslbridge/etc-overrides/" 2>&1 || echo "(没有覆盖缓存：说明宿主 resolv.conf 是普通文件，本来就不需要复制)"

line "1 沙箱内 /etc/resolv.conf 是否可读、非空、不悬空"
A="$(send '{"jsonrpc":"2.0","id":1,"method":"exec","params":{"argv":["sh","-c","ls -l /etc/resolv.conf; echo ---; head -3 /etc/resolv.conf; echo ---; wc -c /etc/resolv.conf"]}}')"
printf '%s\n' "$A"

line "2 沙箱内 /etc/ld.so.preload 是否被掩（宿主有注入时才有意义）"
B="$(send '{"jsonrpc":"2.0","id":2,"method":"exec","params":{"argv":["sh","-c","ls -l /etc/ld.so.preload 2>&1; wc -c /etc/ld.so.preload 2>&1"]}}')"
printf '%s\n' "$B"

line "3 网络：预期**不可用**（isolated，不是缺陷）"
C="$(send '{"jsonrpc":"2.0","id":3,"method":"exec","params":{"argv":["getent","hosts","example.com"]}}')"
printf '%s\n' "$C"

line "4 判定"
verdict() { printf '  %-38s %s\n' "$1" "$2"; }

# 4.1 resolv.conf 在沙箱内可读（读不出内容 = 悬空链接，K14 没修好）
if printf '%s' "$A" | grep -qE 'nameserver|search|options'; then
  verdict "resolv.conf 在沙箱内可读" "PASS"
else
  verdict "resolv.conf 在沙箱内可读" "FAIL（内容为空或读不到）"
fi

# 4.2 不能是 No such file（悬空链接的典型症状）
if printf '%s' "$A" | grep -q "No such file"; then
  verdict "resolv.conf 不悬空" "FAIL（沙箱内看到 No such file）"
else
  verdict "resolv.conf 不悬空" "PASS"
fi

# 4.3 沙箱内应当**看不到网络**（isolated 是设计，不是故障）
if printf '%s' "$C" | grep -qiE 'network is unreachable|Temporary failure in name resolution|No such file'; then
  verdict "网络隔离生效（预期不可用）" "PASS（isolated）"
else
  verdict "网络隔离生效（预期不可用）" "注意：居然能解析？请核对 net 模式"
fi

echo
echo "结论怎么读："
echo "  1 与 2 是 04 §4.4 的验收项 —— 它们绿了，说明 /etc 覆盖真的进了沙箱。"
echo "  3 绿不代表坏：T0/T1 的 net=isolated，沙箱内本就没有网络接口；"
echo "    真正能联网要等 04 §4.2 的 net=shared，那是另一个决策，不在本段范围。"
