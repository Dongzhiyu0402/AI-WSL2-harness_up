#!/usr/bin/env bash
# scripts/dev/build.sh — 不在 Rust 环境里的人也能照着跑
#
# 为什么要有这个脚本：本项目的构建发生在**发行版内**（Windows 侧没有 Rust 工具链），
# 而团队里多数人不在发行版里。所以把"要执行什么、期望看到什么、失败时看哪里"写死在一处。
#
# 用法（在发行版内）：
#   bash /mnt/c/Users/20713/WorkBuddy/2026-12-05-14-05-48/wslbridge/scripts/dev/build.sh
#
# 用法（在 Windows 侧，一步到位）：
#   powershell -Command "wsl.exe -d Ubuntu-24.04 -- bash -lc 'cd /mnt/c/Users/20713/WorkBuddy/2026-12-05-14-05-48/wslbridge && bash scripts/dev/build.sh'"

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$ROOT"

echo "== 1/4 工具链（必须 1.83.0，由 rust-toolchain.toml 钉死）=="
if ! command -v cargo >/dev/null 2>&1; then
  echo "FAIL: 没找到 cargo。先在发行版内装 rustup 1.83.0："
  echo "  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \\"
  echo "    | sh -s -- -y --default-toolchain 1.83.0 --profile minimal --component rustfmt clippy"
  echo "  . \"\$HOME/.cargo/env\""
  exit 2
fi
rustc --version
cargo --version

echo
echo "== 2/4 构建（0 warning 才算过）=="
cargo build --workspace 2>&1 | tail -20
if cargo build --workspace 2>&1 | grep -q '^warning'; then
  echo "FAIL: 有编译警告。warning 在交付里当 error 处理。"
  cargo build --workspace 2>&1 | grep -A3 '^warning' | head -40
  exit 1
fi

echo
echo "== 3/4 单测 =="
cargo test --workspace 2>&1 | tail -25

echo
echo "== 4/4 格式与 lint =="
cargo fmt --all -- --check || { echo "FAIL: 格式不齐。本地跑 cargo fmt --all 再提交。"; exit 1; }
cargo clippy --workspace --all-targets -- -D warnings

echo
echo "OK: 全部通过。二进制在 target/debug/wslbridge"
