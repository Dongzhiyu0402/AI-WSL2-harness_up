//! spawn + 超时 + 进程组回收。**本项目唯一直接起子进程的地方**。
//!
//! 三条实现要点，每条都对应一个真实会出的事：
//! 1. `process_group(0)`：子进程自成进程组，超时时对 **`-pgid`** 发 SIGKILL。
//!    只杀 child 会留下 bwrap 里的孙进程（`--die-with-parent` 只管"父死子死"，
//!    不管"我们主动 kill 一半"）。
//! 2. `env_clear()`：bwrap 不需要任何宿主环境变量，而它的 environ 里若带着
//!    `TOKEN`/`SECRET`，就是一个我们看不见的泄露面。沙箱内环境由 `--setenv` 白名单构造。
//! 3. `wait()` 放在**独立线程**里，主线程用 `recv_timeout` 等。
//!    轮询 `try_wait` 加 `sleep(2ms)` 会给每一次 exec 引入最多 2 ms 抖动——
//!    T0 的目标是 25 ms，2 ms 抖动占 8%，不能接受。

use std::io::{Error, ErrorKind, Write};
use std::os::unix::process::CommandExt; // process_group(0)：见上文要点 1
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::collect::drain;
use crate::signal::signal_name;

/// 一次 spawn 的全部正交事实。
///
/// `exit_code` / `signal` / `timed_out` **互相独立**，不许用一个分支把另一个藏起来
/// （04 §2.2「正交事实规则」）。超时时三者同时成立：`timed_out=true`、
/// `exit_code=124`、`signal=SIGKILL`——它们说的是三件不同的事。
#[derive(Debug, Clone)]
pub struct SpawnOutcome {
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub timed_out: bool,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub stdout_len: u64,
    pub stderr_len: u64,
    pub duration: Duration,
    /// 写 stdin 时的错误。**不吞**：EPIPE 常见但必须能被调用方看到（写进日志）。
    pub stdin_write_error: Option<String>,
}

/// spawn 的失败。归一化在这里做，上层只看到一种形状。
#[derive(Debug)]
pub enum SpawnError {
    /// argv 为空（上层本该用 `INVALID_PARAMS` 拦住，这里是最后一道）。
    EmptyArgv,
    Io(Error),
    /// 杀了进程组却 5 秒内没回收掉。对应协议里的 `TIMEOUT`——这真的是"产不出结果"。
    ReapTimeout,
    /// 收集线程 panic（不应发生；发生了就是内部 bug）。
    CollectorPanic,
}

impl std::fmt::Display for SpawnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SpawnError::EmptyArgv => write!(f, "empty argv"),
            SpawnError::Io(e) => write!(f, "{e}"),
            SpawnError::ReapTimeout => write!(f, "process group did not die within 5s of SIGKILL"),
            SpawnError::CollectorPanic => write!(f, "output collector panicked"),
        }
    }
}

/// 起一个进程，收满输出，到点整组杀掉。
///
/// 注意：**不做任何重试**。exec 是"命令可能已经执行过"的语义，
/// 自动重试会变成"命令被执行两次"（runtime-defensive 的重试边界表）。
pub fn run(
    argv: &[String],
    stdin_bytes: Option<Vec<u8>>,
    timeout: Duration,
    max_output_bytes: usize,
) -> Result<SpawnOutcome, SpawnError> {
    if argv.is_empty() {
        return Err(SpawnError::EmptyArgv);
    }

    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..]);
    cmd.stdin(if stdin_bytes.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    cmd.env_clear();
    cmd.process_group(0);

    let mut child = cmd.spawn().map_err(SpawnError::Io)?;
    let pid = child.id();
    // 计时起点放在 spawn 成功之后：`duration_ms` 的语义是"从 spawn 成功到 wait 返回"，
    // 不含 fork/exec 的准备时间（那部分在 T0 另有单独指标）。
    let started = Instant::now();

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| SpawnError::Io(Error::new(ErrorKind::Other, "stdout pipe missing")))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| SpawnError::Io(Error::new(ErrorKind::Other, "stderr pipe missing")))?;

    // 收集线程必须在 wait 之前起：管道写满会让子进程阻塞，先等 wait 就是死锁。
    let stdout_handle = std::thread::spawn(move || drain(stdout, max_output_bytes));
    let stderr_handle = std::thread::spawn(move || drain(stderr, max_output_bytes));

    // stdin 用独立线程写：若子进程不读 stdin，写在主线程里会把自己堵死。
    let stdin_writer = match stdin_bytes {
        Some(bytes) => {
            let mut pipe = child.stdin.take().ok_or_else(|| {
                SpawnError::Io(Error::new(ErrorKind::Other, "stdin pipe missing"))
            })?;
            Some(std::thread::spawn(move || -> std::io::Result<()> {
                pipe.write_all(&bytes)?;
                pipe.flush()
            }))
        }
        None => None,
    };

    let (tx, rx) = mpsc::channel();
    let waiter = std::thread::spawn(move || {
        // child 的所有权交给等待线程：只有它能 wait() 并真正回收僵尸。
        let status = child.wait();
        let _ = tx.send(status);
    });

    let mut timed_out = false;
    let status: ExitStatus = match rx.recv_timeout(timeout) {
        Ok(Ok(status)) => status,
        Ok(Err(e)) => return Err(SpawnError::Io(e)),
        Err(_elapsed) => {
            timed_out = true;
            kill_group(pid);
            match rx.recv_timeout(Duration::from_secs(5)) {
                Ok(Ok(status)) => status,
                Ok(Err(e)) => return Err(SpawnError::Io(e)),
                Err(_) => return Err(SpawnError::ReapTimeout),
            }
        }
    };

    let duration = started.elapsed();

    let out = stdout_handle
        .join()
        .map_err(|_| SpawnError::CollectorPanic)?
        .map_err(SpawnError::Io)?;
    let err = stderr_handle
        .join()
        .map_err(|_| SpawnError::CollectorPanic)?
        .map_err(SpawnError::Io)?;

    let stdin_write_error = match stdin_writer {
        Some(handle) => match handle.join() {
            // 写失败是**可能发生的正常情况**（子进程没读 stdin 就退出了 → EPIPE），
            // 但必须让调用方看见，所以带出去而不是在这里丢掉。
            Ok(Err(e)) => Some(e.to_string()),
            Ok(Ok(())) => None,
            Err(_) => Some("stdin writer panicked".to_string()),
        },
        None => None,
    };

    let _ = waiter.join();

    let (exit_code, signal) = if timed_out {
        // 超时：三个事实各说各的（D16 / 04 §2.2）
        (Some(124), Some(libc::SIGKILL))
    } else {
        use std::os::unix::process::ExitStatusExt;
        (status.code(), status.signal())
    };

    Ok(SpawnOutcome {
        exit_code,
        signal,
        timed_out,
        stdout: out.buf,
        stderr: err.buf,
        stdout_len: out.total,
        stderr_len: err.total,
        duration,
        stdin_write_error,
    })
}

/// `signal` 字段的字符串形式（`"SIGKILL"`）。
pub fn signal_to_name(sig: Option<i32>) -> Option<String> {
    sig.map(signal_name)
}

/// 对整组发 SIGKILL。
///
/// `process_group(0)` 让 child 成为新进程组组长，所以 `pgid == child.pid`，
/// `kill(-pgid)` 一次覆盖它和它拉起的全部子孙。
fn kill_group(pid: u32) {
    if pid == 0 || pid > i32::MAX as u32 {
        return;
    }
    // 失败（ESRCH）说明整组已经没了 —— 这正是我们想要的结果，所以不报错。
    // SAFETY: 参数已校验；kill(2) 对负 pid 的语义是"发给进程组"。
    unsafe {
        libc::kill(-(pid as i32), libc::SIGKILL);
    }
}

/// 把捕获字节转成**协议字段**的内容与编码（04 §2.3）。
///
/// 合法 UTF-8 → 原样字符串 + `utf8`；不合法 → **原始字节的 base64** + `base64`。
/// **绝不 lossy**：`from_utf8_lossy` 会把非法字节替换成 U+FFFD，那就是"静默替换非法字节"
/// —— 二进制输出会被悄悄改坏，而且调用方无从发现。
pub fn decode(bytes: &[u8]) -> (String, proto::PayloadEncoding) {
    match std::str::from_utf8(bytes) {
        Ok(text) => (text.to_string(), proto::PayloadEncoding::Utf8),
        Err(_) => (crate::b64::encode(bytes), proto::PayloadEncoding::Base64),
    }
}

/// 只给**诊断信息**用的宽松转换（错误 message / `detail.hint`）。
///
/// 名字里带 `diagnostic` 是刻意的：它绝不允许出现在 `stdout`/`stderr` 这种载荷字段里，
/// 那些字段必须走 [`decode`]。有个名字管着，比写一句注释管用。
pub fn diagnostic_text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[cfg(test)]
#[path = "tests_spawn.rs"]
mod tests;
