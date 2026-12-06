//! 信号名映射（`exec.signal` 字段用，04 §2.2 要求 `"SIGKILL"` 这种形式）。
//!
//! 只映射会真实出现在"被信号杀死"结果里的那些；其余给 `SIG<n>`。
//! **不要**在这里做任何判定——判定用的是 `ExitStatus::signal()` 给的整数，
//! 名字只是给人看的。

/// 常见信号 → 名字。未知信号返回 `SIG<n>`，不返回空串（空串会让调用方以为"没有信号"）。
pub fn signal_name(sig: i32) -> String {
    let name = match sig {
        libc::SIGHUP => "SIGHUP",
        libc::SIGINT => "SIGINT",
        libc::SIGQUIT => "SIGQUIT",
        libc::SIGILL => "SIGILL",
        libc::SIGTRAP => "SIGTRAP",
        libc::SIGABRT => "SIGABRT",
        libc::SIGBUS => "SIGBUS",
        libc::SIGFPE => "SIGFPE",
        libc::SIGKILL => "SIGKILL",
        libc::SIGUSR1 => "SIGUSR1",
        libc::SIGSEGV => "SIGSEGV",
        libc::SIGUSR2 => "SIGUSR2",
        libc::SIGPIPE => "SIGPIPE",
        libc::SIGALRM => "SIGALRM",
        libc::SIGTERM => "SIGTERM",
        libc::SIGCHLD => "SIGCHLD",
        libc::SIGSTOP => "SIGSTOP",
        libc::SIGSYS => "SIGSYS",
        other => return format!("SIG{other}"),
    };
    name.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kill_maps_to_sigkill() {
        // 超时那条路径会原样把它放进 exec.signal（04 §9 步 14）
        assert_eq!(signal_name(libc::SIGKILL), "SIGKILL");
        assert_eq!(signal_name(libc::SIGKILL), "SIGKILL");
    }

    #[test]
    fn unknown_signal_is_not_empty() {
        // 64 之后在 Linux 上没有标准信号；返回 SIG<n> 而不是空串
        let s = signal_name(64);
        assert!(!s.is_empty());
        assert_eq!(s, "SIG64");
    }
}
