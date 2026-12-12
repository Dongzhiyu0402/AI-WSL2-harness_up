//! `exec` op 的执行面：argv 构造交给 `sandbox`，spawn/超时交给 [`crate::spawn`]。
//!
//! 这里只做**装配与归一**，不重复两边的逻辑：
//! - 不自己拼 bwrap 参数（否则探针与 exec 就不是同一个沙箱，C1 失效）；
//! - 不自己做 IO 细节（否则超时与回收会出现第二份实现）。
//!
//! 归一化只在一个地方发生：`SpawnError` → `ErrorData`。调用方永远只看见 `ErrorData`，
//! 不需要判断"这个错是谁抛的"（runtime-defensive 纪律 2）。

use std::time::Duration;

use proto::ops::NetMode;
use proto::{
    ErrorCode, ErrorData, ExecParams, ExecResult, ExecSandbox, DEFAULT_MAX_OUTPUT_BYTES,
    DEFAULT_TIMEOUT_MS,
};
use sandbox::{build_argv_full_with_etc, CallerIdentity, HostLayout};

use crate::bwrap::PinnedBwrap;
use crate::spawn::{self, SpawnError};
use crate::ErrorResult;

/// 一次 exec 的全部输入。
///
/// `sandbox_level` 由上层（bin）持有——它来自启动时的 F1/F2/A10 判定结果，
/// 不是这里能算出来的东西；`exec` 只负责如实回填。
pub struct ExecRequest<'a> {
    pub pinned: &'a PinnedBwrap,
    pub caller: CallerIdentity,
    pub layout: &'a HostLayout,
    pub params: &'a ExecParams,
    pub net: NetMode,
    pub sandbox_level: &'a str,
    /// `/etc` 的逐文件只读覆盖（04 §4.4），启动时算好、每次 exec 复用。
    /// 缺省空切片即可——没有覆盖时行为与之前**完全一致**。
    pub etc_binds: &'a [(String, String)],
    /// 调用方显式要求的挂载：`(宿主, 沙箱内, 是否可写)`（04 §4.3）。
    /// 空切片 = 只挂 cwd，与此前行为一致。
    pub mounts: &'a [(String, String, bool)],
}

/// 执行一次 `exec`。
///
/// **非 0 退出码不是 error**：它原样进 `exit_code`，`error` 字段为空（D16 / 04 §2.7 纪律 4）。
/// **超时也不是 error**：`timed_out=true` + `exit_code=124` + `signal="SIGKILL"`。
pub fn exec(req: &ExecRequest<'_>) -> ErrorResult<ExecResult> {
    if req.params.argv.is_empty() {
        return Err(Box::new(
            ErrorData::new(ErrorCode::InvalidParams)
                .field("argv")
                .message("argv must contain at least one element"),
        ));
    }

    let timeout_ms = req.params.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS);
    let max_output = req
        .params
        .max_output_bytes
        .unwrap_or(DEFAULT_MAX_OUTPUT_BYTES) as usize;

    let argv = build_argv_full_with_etc(
        &req.pinned.path,
        req.caller.uid,
        req.caller.gid,
        req.params,
        req.net,
        req.layout,
        req.etc_binds,
        req.mounts,
    );

    let stdin_bytes = req.params.stdin.as_ref().map(|s| s.as_bytes().to_vec());

    let outcome = spawn::run(
        &argv,
        stdin_bytes,
        Duration::from_millis(timeout_ms),
        max_output,
    )
    .map_err(map_spawn_error)?;

    // 04 §2.2 写的是 `int|null`；proto 的 T0 形状是 `int`，所以被信号杀死时
    // 按 shell 惯例给 128+n，**同时**在 signal 字段里给名字（信息不丢）。
    // 已作为契约偏差上报：要么 proto 把 exit_code 改成 Option，要么把这条惯例写进规格。
    let exit_code = match outcome.exit_code {
        Some(code) => code,
        None => match outcome.signal {
            Some(sig) => 128 + sig,
            None => -1,
        },
    };

    // 载荷字段一律走 decode（非 UTF-8 → base64），**绝不 lossy**（04 §2.3）。
    let (stdout, stdout_encoding) = spawn::decode(&outcome.stdout);
    let (stderr, stderr_encoding) = spawn::decode(&outcome.stderr);

    // 截断标志与真实长度是两件事：一个说"有没有被截"，一个说"一共多少"。
    let stdout_truncated = outcome.stdout_len > outcome.stdout.len() as u64;
    let stderr_truncated = outcome.stderr_len > outcome.stderr.len() as u64;

    Ok(ExecResult {
        exit_code,
        stdout,
        stderr,
        stdout_encoding,
        stderr_encoding,
        stdout_len: outcome.stdout_len,
        stderr_len: outcome.stderr_len,
        stdout_truncated,
        stderr_truncated,
        timed_out: outcome.timed_out,
        signal: spawn::signal_to_name(outcome.signal),
        duration_ms: u64::try_from(outcome.duration.as_millis()).unwrap_or(u64::MAX),
        sandbox: ExecSandbox {
            level: req.sandbox_level.to_string(),
            // T0 不开 interop，所以永远不 degraded；开了 interop 才置 true 并写明原因（04 §4.6.3）。
            degraded: false,
            net: req.net,
        },
    })
}

/// 把 `SpawnError` 归一成协议错误。**唯一**的错误形状出口。
fn map_spawn_error(e: SpawnError) -> Box<ErrorData> {
    Box::new(match e {
        SpawnError::EmptyArgv => ErrorData::new(ErrorCode::InvalidParams)
            .field("argv")
            .message("argv must contain at least one element"),
        SpawnError::Io(err) => ErrorData::new(ErrorCode::SpawnFailed)
            .message(format!("spawning failed: {err}"))
            .hint("检查 bwrap 是否可执行、cwd 是否存在；不要自动重试（命令可能已执行）"),
        // 真的"产不出结果"才是 TIMEOUT（D16）。命令自己超时走结果字段。
        SpawnError::ReapTimeout => ErrorData::new(ErrorCode::Timeout).message(
            "process group did not die within 5s of SIGKILL; backend cannot produce a result",
        ),
        SpawnError::CollectorPanic => {
            ErrorData::new(ErrorCode::Internal).message("output collector panicked (internal bug)")
        }
    })
}
