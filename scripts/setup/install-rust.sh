#!/usr/bin/env bash
# install-rust.sh — 在发行版内装 Rust 工具链（普通用户身份，不要 root）
#
# 用法：wsl -d <distro> -- bash <本脚本路径> [toolchain]
# 默认 1.83.0（DECISIONS D22：不用 apt 的 rustc —— 源版本偏旧且不受 rust-toolchain.toml 控制）
#
# 为什么不用 `apt install rustc`：
#   1) Ubuntu 源里的版本偏旧；
#   2) 它不受仓库根 `rust-toolchain.toml` 约束，两套工具链会打架。

set -uo pipefail

TOOLCHAIN="${1:-1.83.0}"

if command -v cargo >/dev/null 2>&1; then
  echo "rust=already_present"
  cargo --version
  rustc --version
  exit 0
fi

if ! command -v curl >/dev/null 2>&1; then
  echo "rust=need_curl（先跑 install-deps.sh）"
  exit 1
fi

echo "安装 rustup + toolchain $TOOLCHAIN（profile=minimal）..."
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
  | sh -s -- -y --default-toolchain "$TOOLCHAIN" --profile minimal

# 让本次 shell 能立刻用上 cargo
if [ -f "$HOME/.cargo/env" ]; then
  # shellcheck disable=SC1091
  . "$HOME/.cargo/env"
fi

if command -v cargo >/dev/null 2>&1; then
  echo "rust=installed"
  cargo --version
  rustc --version
  exit 0
fi

echo "rust=install_failed"
echo "检查：发行版能否访问 static.rust-lang.org；或 \$HOME/.cargo/bin 是否在 PATH"
exit 1
