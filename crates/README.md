# crates/ — 后端 crate 划分

> 依赖方向单向（`docs/08` R-1…R-7）：上层依赖下层，下层**不得**反向 import。
> **不建空壳 crate**（C5）：crate 目录存在就必须有真实实现，空壳会诱使人在里面写错位置的代码，
> 也会让 workspace 在解析阶段就失败（真机踩过：声明了三个不存在的 member，`cargo build` 第一步就红）。

## 当前成员

| crate | 职责 | 允许依赖 | 禁止 |
|---|---|---|---|
| `proto` | JSON-RPC 2.0 信封、op 类型、错误码枚举、阈值常量与纯函数 | `serde` / `serde_json` | **任何 IO**（读 `RLIMIT_STACK`、`realpath`、`spawn` 都不许进这里）；不依赖任何内部 crate |
| `sandbox` | **只构造 bwrap argv，不 spawn** | `proto` | 不执行进程、不做 IO |
| `execops` | 真去 spawn、收 stdout/stderr、判超时、跑 A10 断言 | `proto` / `sandbox` | 不自己拼 argv |
| `wslbridge`（bin） | stdin/stdout 上的 JSON-RPC 循环 + `--bench-t0` | 以上全部 | 不绕过 `execops` 直接 spawn |

## 当前状态（2026-12-05）

- `proto`：**已实现并通过真机编译**（`cargo build -p proto` + `cargo test -p proto` → 25 passed / 0 failed）。
- `sandbox` / `execops` / `wslbridge`：**尚未创建**。T0 的闸门数据需要它们，任务已派给后端。

## 硬约束（写代码前先看 `DECISIONS.md`）

- **禁 `--unshare-all` 与任何 `-try` 变体**（D18）：它含两个 `-try`，失败时静默继续且退出码 0。
- **bwrap 路径启动时解析一次并 `realpath` 钉死**，此后不查 PATH（D28）。
- **不传 `--uid` / `--gid`**（D29）：映射正常时 inside 1000 会落进未映射区变 `nobody`；
  身份正确性靠 A10 双断言。
- **任何需要跨调用存活的状态都不放 `/tmp`**（D35）：WSL 会在两次调用之间终止发行版，`/tmp` 是 tmpfs。
- **非 0 退出不是 error**：命令失败是成功结果（`exit_code != 0` + `timed_out` 字段）。
- **协议形状以代码生成的 `hello.capabilities` 为唯一权威**，不在文档里维护「已实现清单」。

## 本目录的对外表述纪律

本目录下的任何 README / 注释都受门禁约束：
- 不得出现「沙箱内文件可信」「沙箱内代码安全」「已隔离不可信代码」「安全沙箱」等表述；
- 引用实测性能数字必须同时给出 **N** 与**前提**（是否已迁进 ext4），缺一即判违规。
