#!/usr/bin/env bash
# verify-cargo-fetch.sh — 最终验收：沙箱内真的能跑 cargo fetch
#
# 这是这一整轮的唯一硬证据：
#   前面证明了「沙箱能起」「DNS 能解」「TCP/TLS 能通」「mounts 能挂」，
#   但那些都是我们自己的探针。**只有 cargo 自己说成功，才算"能装依赖"。**
#
# 两个用例，缺一不可：
#   A 不给 mounts → cargo 应当 not found（证明"沙箱默认看不见 $HOME 里的工具链"是真的）
#   B 给 mounts + --net shared → cargo fetch 退出 0，且 Cargo.lock 与 registry 缓存出现
#
# 用法：
#   wsl -d Ubuntu-24.04 -- bash /mnt/c/Users/20713/WorkBuddy/2026-12-05-14-05-48/wslbridge/scripts/perf/verify-cargo-fetch.sh

set -uo pipefail
REPO="/mnt/c/Users/20713/WorkBuddy/2026-12-05-14-05-48/wslbridge"
BIN="$REPO/target/release/wslbridge"
PROJ="$HOME/.cache/wslbridge/scratch/fetchproj"
CARGO_BIN="$HOME/.cargo/bin/cargo"
line() { printf '\n===== %s =====\n' "$*"; }
send() { printf '%s\n' "$2" | "$BIN" --stdio $1 2>&1; }

[ -x "$BIN" ] || { echo "缺少 $BIN，先 cargo build --release -p wslbridge"; exit 2; }
[ -x "$CARGO_BIN" ] || { echo "宿主没有 $CARGO_BIN：本机装 Rust 了吗？"; exit 2; }

# 夹具：一个只需要一个依赖的小 crate。版本写死，避免"解析到最新"引入别的变量。
rm -rf "$PROJ"
mkdir -p "$PROJ/src"
cat > "$PROJ/Cargo.toml" <<'TOML'
[package]
name = "fetchproj"
version = "0.1.0"
edition = "2021"

[dependencies]
libc = "=0.2.169"
TOML
echo 'fn main() {}' > "$PROJ/src/main.rs"

echo "binary = $BIN"
echo "proj   = $PROJ"
echo "cargo  = $CARGO_BIN"
echo "cargo --version: $("$CARGO_BIN" --version 2>&1)"
# 数 `*.crate` 文件，不是数目录：`registry/cache` 下面是一层 index 目录，
# 直接 `ls | wc -l` 永远得到 1，会让人以为"缓存没变"（我第一次就是这么写错的）。
crate_count() { find "$HOME/.cargo/registry/cache" -name '*.crate' 2>/dev/null | wc -l; }
echo "registry 现有 .crate 文件: $(crate_count)"

line "A 不给 mounts：cargo 在沙箱内应不可见"
A="$(send "--net shared" "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"exec\",\"params\":{\"argv\":[\"$CARGO_BIN\",\"fetch\"],\"cwd\":\"$PROJ\"}}")"
printf '%s\n' "$A"

line "B mounts=[~/.cargo rw, ~/.rustup rw] + --net shared：应成功"
B="$(send "--net shared" "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"exec\",\"params\":{\"argv\":[\"$CARGO_BIN\",\"fetch\"],\"cwd\":\"$PROJ\",\"timeout_ms\":120000,\"mounts\":[{\"src\":\"$HOME/.cargo\",\"mode\":\"rw\"},{\"src\":\"$HOME/.rustup\",\"mode\":\"rw\"}]}}")"
printf '%s\n' "$B"

line "C 副作用：Cargo.lock 与 registry 缓存是否真的产生"
if [ -f "$PROJ/Cargo.lock" ]; then echo "Cargo.lock: 存在（$(wc -c < "$PROJ/Cargo.lock") 字节）"; else echo "Cargo.lock: 缺失"; fi
echo "registry 现有 .crate 文件: $(crate_count)（应比上面多 1）"

line "判定"
verdict() { printf '  %-40s %s\n' "$1" "$2"; }

if printf '%s' "$A" | grep -qE '"exit_code":(126|127)|not found|No such file'; then
  verdict "A 无 mounts 时 cargo 不可见" "PASS（证明工具链不在沙箱默认视野内）"
elif printf '%s' "$A" | grep -q '"exit_code":0'; then
  verdict "A 无 mounts 时 cargo 不可见" "注意：居然能跑？请核对是否真的用了沙箱"
else
  verdict "A 无 mounts 时 cargo 不可见" "符合预期（非 0 退出）"
fi

if printf '%s' "$B" | grep -q '"exit_code":0'; then
  verdict "B cargo fetch 成功（mounts + shared）" "PASS —— 沙箱内能装依赖"
else
  verdict "B cargo fetch 成功（mounts + shared）" "FAIL —— 看上面的 stderr 归因"
fi

if [ -f "$PROJ/Cargo.lock" ]; then
  verdict "C Cargo.lock 产生" "PASS（cargo 真的解析并写盘了）"
else
  verdict "C Cargo.lock 产生" "FAIL —— fetch 没真正完成"
fi

echo
echo "B 失败时按 stderr 分三类："
echo "  · 'not found' / ENOENT        → mounts 没生效（检查 src 是否在 allowlist 内、dst 是否在 HOME 下）"
echo "  · 'failed to resolve' / DNS   → 网络或 resolv.conf（回去看 verify-net-dns.sh）"
echo "  · 'Permission denied' 写缓存  → mounts 的 mode 不是 rw"
