//! `RLIMIT_STACK` 读取（D27）。
//!
//! 为什么必须运行时读、不许写死 1 MiB：内核限制 argv+env 字符串总量为
//! `RLIMIT_STACK / 4`。若用户或某个 Harness 把栈调到 2 MiB，真实上限降到 512 KiB；
//! 这时我们若按 1 MiB 放行，就会放过去再被内核以 `E2BIG` 打回，而我们只能把它
//! 映射成 `SPAWN_FAILED` —— **把调用方的错归因成环境问题，是最贵的错误**（04 §2.2）。
//!
//! 纯计算在 `proto::clamp_argv_total`（proto 不许有 IO），syscall 在这里。

use std::io;

/// 读当前进程的栈软限制（字节）。
///
/// `rlim_cur` 可能是 `RLIM_INFINITY`（= u64::MAX），`proto::clamp_argv_total` 认得它。
pub fn read_rlimit_stack() -> io::Result<u64> {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: getrlimit 只写我们提供的结构体；RLIMIT_STACK 是常量资源号。
    let rc = unsafe { libc::getrlimit(libc::RLIMIT_STACK, &mut limit) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(limit.rlim_cur as u64)
}

/// `hello.limits.max_argv_total` 的实际取值：`min(1 MiB, RLIMIT_STACK/4)`。
///
/// 返回 `Err` 时**不要**自己编一个数填进 `hello`：调用方（bin）应当对 `fd 2`
/// 打一行告警，再取 `clamp_argv_total(RLIM_INFINITY)`（即 1 MiB，两者中**较小**的那个），
/// 这样即使读失败也不会放过去超过内核限制的值。
pub fn effective_argv_total() -> io::Result<u64> {
    Ok(proto::clamp_argv_total(read_rlimit_stack()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stack_limit_is_readable_and_sane() {
        let bytes = read_rlimit_stack().expect("getrlimit(RLIMIT_STACK) 在 Linux 上不应失败");
        // 正常机器要么是有限的几 MiB，要么是 RLIM_INFINITY
        assert!(
            bytes > 0,
            "栈限制不可能是 0（真为 0 时内核连 exec 都做不了）"
        );
    }

    #[test]
    fn effective_value_is_never_above_cap() {
        let eff = effective_argv_total().expect("rlimit");
        assert!(eff <= proto::MAX_ARGV_TOTAL_CAP, "上限不许超过 1 MiB");
        assert_eq!(
            eff,
            proto::clamp_argv_total(read_rlimit_stack().expect("rlimit"))
        );
    }
}
