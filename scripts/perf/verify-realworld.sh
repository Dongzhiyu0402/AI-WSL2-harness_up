#!/usr/bin/env bash
# verify-realworld.sh — 真跑一次：沙箱 + --net shared 能不能真的把东西拉下来
#
# 这条和前面几条验的不是一回事：
#   verify-t0      验「沙箱有多快」
#   verify-net-dns 验「DNS 通不通」
#   这一条验「拿 DNS 解析出来的地址，真的能建立连接、真的能取回内容」
#
# 三层递进，因为每层失败的原因完全不同：
#   ① TCP 连通（bash /dev/tcp，不依赖任何外部命令）
#      → 失败可能是"这个目标被墙/被挡"，不等于沙箱不能联网；以 ② 为准
#   ② 取回真实内容（curl，若宿主装了）
#      → 失败=代理/TLS/证书问题（`--etc` 的 ssl 目录就是为它准备的）
#   ③ 工具链（npm / cargo）
#      → **注意**：这两个通常装在 `$HOME/.cargo`、`/usr/lib/node_modules`，
#        而沙箱只挂 cwd，所以很可能"宿主能跑、沙箱里找不到"。这不是 bug，
#        是"工具链缓存不在 allowlist 内"的直接后果，脚本会如实报出来。
#
# 用法：
#   wsl -d Ubuntu-24.04 -- bash /mnt/c/Users/20713/WorkBuddy/2026-12-05-14-05-48/wslbridge/scripts/perf/verify-realworld.sh

set -uo pipefail
REPO="/mnt/c/Users/20713/WorkBuddy/2026-12-05-14-05-48/wslbridge"
BIN="$REPO/target/release/wslbridge"
WORK="$HOME/.cache/wslbridge/scratch/realworld"
line() { printf '\n===== %s =====\n' "$*"; }
send() { printf '%s\n' "$2" | "$BIN" --stdio $1 2>&1; }

[ -x "$BIN" ] || { echo "缺少 $BIN，先 cargo build --release -p wslbridge"; exit 2; }
mkdir -p "$WORK"
echo "binary = $BIN"
echo "work   = $WORK"

line "宿主侧能力（决定哪几层能测）"
for t in curl wget npm node cargo; do
  p="$(command -v "$t" 2>/dev/null || true)"
  printf '  %-6s %s\n' "$t" "${p:-<未安装>}"
done
echo "  代理环境变量:"
env | grep -iE '^(http|https|no)_proxy=' | sed 's/^/    /' || echo "    （无）"

line "① TCP 连通（bash /dev/tcp，零外部依赖）"
R1="$(send "--net shared" '{"jsonrpc":"2.0","id":1,"method":"exec","params":{"argv":["sh","-c","timeout 5 bash -c \"exec 3<>/dev/tcp/static.crates.io/443 && echo TCP_OK\" 2>&1 || echo TCP_FAIL; getent hosts static.crates.io | head -2 || true"]}}')"
printf '%s\n' "$R1"

line "② 取回真实内容（curl，若宿主有）"
if command -v curl >/dev/null 2>&1; then
  R2="$(send "--net shared" '{"jsonrpc":"2.0","id":2,"method":"exec","params":{"argv":["curl","-sS","-m","15","-o","/dev/null","-w","http_code=%{http_code} tls=%{ssl_verify_result}\\n","https://crates.io/"]}}')"
else
  R2='{"note":"宿主没有 curl，跳过第二层"}'
fi
printf '%s\n' "$R2"

line "③ 工具链（很可能在沙箱里找不到，属预期）"
R3="$(send "--net shared" "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"exec\",\"params\":{\"argv\":[\"sh\",\"-c\",\"command -v cargo || echo 'cargo: not visible in sandbox'; command -v npm || echo 'npm: not visible in sandbox'\"]}}")"
printf '%s\n' "$R3"

line "判定"
verdict() { printf '  %-40s %s\n' "$1" "$2"; }

if printf '%s' "$R1" | grep -q 'TCP_OK'; then
  verdict "① TCP 到 static.crates.io:443" "PASS —— 沙箱内能建立外连"
else
  verdict "① TCP 到 1.1.1.1:443" "FAIL —— 查 WSL NAT / 防火墙，与沙箱无关"
fi

# 判据是"TLS 握手成功 + 收到了 HTTP 响应"，不是"必须 200"：
# 404/301 同样证明连接与证书链成立，用状态码卡 200 会制造假阴性。
if printf '%s' "$R2" | grep -qE 'http_code=(200|204|301|302|403|404)' && printf '%s' "$R2" | grep -q 'tls=0'; then
  verdict "② HTTPS 取回内容（crates.io）" "PASS —— TLS 握手成功、证书链可用"
elif printf '%s' "$R2" | grep -q '跳过'; then
  verdict "② HTTPS 取回内容" "未测（宿主无 curl）"
else
  verdict "② HTTPS 取回内容" "FAIL —— 看 stderr：证书 / 代理 / DNS 各有不同说法"
fi

if printf '%s' "$R3" | grep -q 'not visible in sandbox'; then
  verdict "③ 工具链在沙箱内" "不可见（预期：装在 \$HOME，而沙箱只挂 cwd）"
else
  verdict "③ 工具链在沙箱内" "可见 —— 可以直接跑构建"
fi

echo
echo "怎么看这三层："
echo "  ① 绿 = 网络这一层成立，与工具链无关。"
echo "  ② 绿 = 证书链也成立（/etc/ssl 那几项绑对了）；红且报证书错 = 清单缺 ca-certificates。"
echo "  ③ 不可见不是缺陷：要跑 cargo/npm，得把它们的安装位置加进 allowlist（04 §4.3 的 roots），"
echo "     那是 policy 配置，不是沙箱能力问题。"
