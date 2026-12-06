//! `execops` — 本项目**唯一**真正 spawn 的地方（08 §2：`sandbox` 只造 argv，这里执行）。
//!
//! 与 `sandbox` 的分工是一条硬约束（R-3）：`sandbox` 是纯函数、可快照；
//! `execops` 负责一切会失败、会超时、会留下子进程的动作。把这两件事混在一起，
//! 就没法再用"argv 逐字节相同"证明"探针跑的是同一个沙箱"（04 §4.6.0.1.1 的 C1）。
//!
//! 本 crate 的五条运行时纪律（每条都有对应缺陷）：
//! 1. **正交事实独立上报**：`exit_code` / `signal` / `timed_out` 分别给，不做 `if timed_out` 分支掩盖。
//! 2. **失败只有一种对外表示**：内部 `io::Error` / `SpawnError` 一律归一成 `ErrorData`。
//! 3. **清理必须到达静止**：超时先 kill 整个进程组，再等 `wait()` 真回收，不留孤儿。
//! 4. **重试边界显式**：exec 是"写"语义（命令可能已执行），**零自动重试**。
//! 5. **环境不许可预测**：spawn 前 `env_clear()`，沙箱内环境只由 `--setenv` 白名单构造。

// `ErrorData` 是协议形状（8 个可选 detail 字段，约 270 字节），作为 `Err` 返回会触发
// clippy::result_large_err。装箱只是把同样的字节挪到堆上、再解一次引用，而这条错误
// **在成功路径上根本不构造** —— 所以明确 allow，而不是为了过 lint 去改协议形状。
#![allow(clippy::result_large_err)]

pub mod bwrap;
pub mod collect;
pub mod exec;
pub mod rlimit;
pub mod selfcheck;
pub mod signal;
pub mod spawn;
pub mod statepath;
pub mod uidcheck;

pub use bwrap::{
    parse_version, resolve_bwrap, verify_version, PinnedBwrap, ResolvedBwrap, ResolvedBy,
    CONFIG_ENV, MIN_BWRAP_VERSION, PRIVATE_BWRAP_PATH,
};
pub use collect::Collected;
pub use exec::{exec, ExecRequest};
pub use rlimit::{effective_argv_total, read_rlimit_stack};
pub use selfcheck::f2_hard_switch;
pub use spawn::{bytes_to_text, run as spawn_run, signal_to_name, SpawnError, SpawnOutcome};
pub use statepath::{
    ensure_dir, new_session_id, scratch_dir, state_root, StatePathError,
};
pub use uidcheck::{run_uid_assert, to_error as uid_assert_error};
