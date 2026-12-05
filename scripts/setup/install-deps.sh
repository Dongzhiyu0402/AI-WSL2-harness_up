#!/usr/bin/env bash
# install-deps.sh — 安装 T0/M1 需要的依赖（由 01-bootstrap.ps1 调用）
#
# 为什么单独成文件：
#   最初这段逻辑是当作命令行参数传给 `wsl.exe -- bash -lc "<脚本>"` 的。
#   PowerShell 5.1 在传递原生命令参数时会丢掉内层双引号，
#   于是 `grep -E "^(E:|W: Failed)"` 变成裸括号，bash 直接语法错误（rc=2）。
#   多行 + 含引号的脚本不应该走参数传递 —— 写成文件，路径是纯 ASCII，最稳。
#
# 设计要点：
#   1. 不以 apt-get update 成功为前提。第三方源（如 rabbitmq/cloudsmith 无 noble Release）
#      坏掉时 apt-get update 返回 100，但那与本项目无关，不该阻断安装。
#   2. 全齐则完全不动系统（dpkg -s 命中即 exit 0）。
#   3. 日志放状态目录，不放 /tmp —— WSL 会在两次调用之间终止发行版，/tmp 是 tmpfs。

set -uo pipefail
export DEBIAN_FRONTEND=noninteractive

PKGS="bubblewrap uidmap git curl ca-certificates build-essential pkg-config libssl-dev"

if dpkg -s $PKGS >/dev/null 2>&1; then
  echo "deps=all_present"
  exit 0
fi

STATE_DIR="${XDG_STATE_HOME:-$HOME/.cache}/wslbridge"
mkdir -p "$STATE_DIR"
LOG="$STATE_DIR/apt-update.log"

if apt-get update -qq >"$LOG" 2>&1; then
  echo "apt_update=ok"
else
  echo "apt_update=partial_fail（第三方源问题，不阻断本次安装）"
  echo "---- 失败的源 ----"
  grep -E '^(E:|W: Failed)' "$LOG" | head -6 || true
  echo "------------------"
fi

if apt-get install -y --no-install-recommends $PKGS; then
  echo "deps=installed"
  exit 0
fi

echo "deps=install_failed"
echo "处置建议："
echo "  1) 禁用损坏的第三方源后重试：sudo sed -i '/cloudsmith.io/d' /etc/apt/sources.list.d/*.list"
echo "  2) 缓存 sudo 凭据：在终端里手动跑一次 sudo，再重跑本脚本"
echo "  3) 确认网络：发行版需能访问 archive.ubuntu.com"
exit 1
