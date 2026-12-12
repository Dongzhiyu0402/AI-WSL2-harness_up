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

use proto::ErrorData;

/// 本 crate 的错误返回形状：`Result<T, Box<ErrorData>>`。
///
/// 为什么装箱而不是 `Result<T, ErrorData>`：`ErrorData` 实测 **≈270 字节**
/// （`detail` 里 8 个 `Option<String>`，每个 24 字节），直接做 `Err` 会把**每个**
/// 返回点的栈帧撑大 —— 这正是 `clippy::result_large_err` 的 128 字节门槛所针对的。
///
/// 成本只落在**失败路径**（本来就要分配一次），成功路径上 `Box` 是 8 字节指针。
/// 这里用类型别名统一，而不是在每个文件写一遍 `#[allow]`：allow 会把以后新加的
/// 同类签名一起放过，别名不会。
///
/// **复议点（M1）**：不要为了"少一次分配"改回 `Result<T, ErrorData>` —— 那样 lint 与
/// 栈占用都会回来。若失败路径真的变热，该改的是 `ErrorData` 的形状（`detail` 的 8 个
/// `Option<String>` 收成一个 boxed 子结构），而不是这一层。
pub type ErrorResult<T> = Result<T, Box<ErrorData>>;

pub mod allow;
pub mod b64;
pub mod bwrap;
pub mod collect;
pub mod etc;
pub mod exec;
pub mod open;
pub mod path;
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
pub use etc::{bind_args as etc_bind_args, describe_masked as etc_describe_masked, prepare as prepare_etc, EtcOverrides};
pub use exec::{exec, ExecRequest};
pub use open::{etag_of, open_ro, verify_no_symlink_chain, OpenedRead};
pub use path::{classify, lex_normalize, starts_with_components, AllowList, Plane, Route};
pub use rlimit::{effective_argv_total, read_rlimit_stack};
pub use selfcheck::f2_hard_switch;
pub use spawn::{
    decode, diagnostic_text, run as spawn_run, signal_to_name, SpawnError, SpawnOutcome,
};
pub use statepath::{ensure_dir, new_session_id, scratch_dir, state_root, StatePathError};
pub use uidcheck::{run_uid_assert, to_error as uid_assert_error};
