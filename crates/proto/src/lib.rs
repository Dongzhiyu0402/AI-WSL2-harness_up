//! `proto` — 协议地基。只做 re-export，不写逻辑（08 §4：lib.rs ≤ 40 行）。
//!
//! 硬约束 R-1：本 crate 不依赖任何内部 crate，也不做任何 IO。
//! 需要读 `RLIMIT_STACK`、`realpath`、`spawn` 的东西一律不进这里。

pub mod envelope;
pub mod errors;
pub mod limits;
pub mod method;
pub mod ops;

pub use errors::{ErrorCode, ErrorData, ErrorDetail, Reason};
pub use limits::{
    clamp_argv_total, DEFAULT_MAX_OUTPUT_BYTES, DEFAULT_TIMEOUT_MS, MAX_ARGV_COUNT,
    MAX_ARGV_STRLEN, MAX_ARGV_TOTAL_CAP, MAX_CHUNK_BYTES, MAX_ENV_COUNT, MAX_FRAME_BYTES,
    MAX_INFLIGHT_OPS, MAX_INLINE_BYTES, MAX_JSON_DEPTH, MAX_MAX_OUTPUT_BYTES, MAX_SESSIONS,
    MAX_STDIN_INLINE_BYTES, MAX_TIMEOUT_MS, MIN_MAX_OUTPUT_BYTES, MIN_TIMEOUT_MS, PATH_MAX,
    SESSION_TTL_MS,
};
pub use ops::exec::{ExecParams, ExecResult, ExecSandbox};
pub use ops::hello::{
    Assertions, BackendInfo, BwrapInfo, DistroInfo, HelloParams, HelloResult, LimitsInfo,
    SandboxInfo, PROTO_VERSION,
};
pub use envelope::json_depth;
pub use method::{method_not_found, Method};
pub use ops::NetMode;
