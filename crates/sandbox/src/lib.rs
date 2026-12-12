//! `sandbox` — bwrap argv 构造。**纯函数，不 spawn、不做 IO**（08 §2 的 R-3）。
//!
//! 为什么必须是纯函数（08 §2 原文）：argv 是这个项目最该被锁死的部分。
//! 纯函数可以用快照测试逐字节锁住，改一个参数就 diff 出来；一旦这里能 spawn，
//! "探针跑的是不是同一个沙箱"就失去了结构性保证（04 §4.6.0.1.1 的 C1）。
//!
//! 三条禁令直接落在代码里，不靠注释提醒：
//! - **D18**：禁止 `--unshare-all` 与任何 `-try` 变体。前者展开成两个 `-try`，
//!   失败时静默继续且退出码 0 —— 那正好是 fail-closed 要防的事，却藏在"标准写法"里。
//! - **D29 路线 B**：禁止传 `--uid`/`--gid`。映射正常时 inside 1000 不在映射内，
//!   进程会掉成 `65534`(nobody)，症状是"权限错误"而已，极难归因。
//!   身份正确性改由 A10 双断言（[`probe`] 的判据 + `execops` 的执行）保证。
//! - **D21**：`/mnt` 完全不挂，`/init` 不挂。`ro-bind /mnt` 不阻断执行
//!   （`execve` 只要读 + 执行位），只读挂载等于制造假安全感。

pub mod argv;
pub mod probe;
pub mod spec;

pub use argv::{
    build_argv, build_argv_full, build_argv_full_with_etc, build_argv_with_layout, build_probe_argv,
    build_probe_argv_with_layout,
};
pub use probe::{
    a10_inner_script, a10_spec, evaluate_a10, outcome_reason, UidAssertOutcome, UidProbeSpec,
};
pub use spec::{
    effective_cwd, effective_env, net_mode_for_t0, CallerIdentity, HostLayout, ProbeSpec,
    DEFAULT_PATH, FORBIDDEN_ENV_KEYS, PASS_THROUGH_ENV_KEYS, SANDBOX_HOSTNAME,
};

#[cfg(test)]
mod tests_argv;
