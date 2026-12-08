//! 协议流独占 fd 1（04 §1.4 / 08 的 X6）。
//!
//! 做法：启动第一步 `dup(1)` 存成协议 fd，然后让 **fd 1 指向 fd 2**。
//! 此后：协议帧写协议 fd，任何日志/第三方库的 `println!` 都落到 fd 2。
//!
//! 为什么要这么绕：`println!` 是 std 提供的、**默认写 fd 1** 的接口。只要
//! fd 1 还是协议流，任何一处遗漏的 `println!`（包括将来引入的依赖里的）
//! 都会往帧中间插一行人类可读文本，客户端解析器就废了。把 fd 1 让给日志之后，
//! 这类污染**在物理上不可能发生**，而不是靠代码评审保证。

use std::fs::File;
use std::os::unix::io::FromRawFd;

/// 复制 fd 1 作为协议流，并把 fd 1 重定向到 fd 2。
///
/// 失败时返回 `Err` 而**不是**继续跑：拿不到独立的协议 fd，就意味着协议流随时可能
/// 被日志污染，那样跑起来的进程比不跑更糟（客户端会收到解析错误，却查不到原因）。
pub fn claim_protocol_fd() -> std::io::Result<File> {
    // SAFETY: dup/dup2 的失败通过返回值检查；fd 0/1/2 由进程启动保证已打开。
    let proto_fd = unsafe { libc::dup(libc::STDOUT_FILENO) };
    if proto_fd < 0 {
        return Err(std::io::Error::last_os_error());
    }

    // SAFETY: 同上。把 fd 1 指向 fd 2 之后，`println!` 变成日志。
    let rc = unsafe { libc::dup2(libc::STDERR_FILENO, libc::STDOUT_FILENO) };
    if rc < 0 {
        let err = std::io::Error::last_os_error();
        // proto_fd 已复制出来但用不上了，必须显式关掉，否则每次重试泄漏一个 fd。
        // SAFETY: proto_fd 由我们 dup 出来且尚未交给 File。
        unsafe {
            libc::close(proto_fd);
        }
        return Err(err);
    }

    // SAFETY: proto_fd 是刚 dup 出来的新 fd，所有权移交给 File，不会二次关闭。
    Ok(unsafe { File::from_raw_fd(proto_fd) })
}
