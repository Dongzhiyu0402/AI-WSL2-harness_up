//! 18/19 个统一错误码（04 §2.7）+ 细分 `reason` 枚举。
//!
//! **码名与整数码的对应关系只能从这张表来。** 04 §2.7.2 规定：
//! - `error.code`（int）只给不支持 `data` 的通用 JSON-RPC 客户端做粗分类；
//! - `error.data.err`（string）是**唯一**允许适配器与测试用来分支的字段；
//! - `error.data.reason` 是细分原因，QA 按它断言。
//!
//! 数了一下：04 §2.7 的表有 **19** 行，而 D16 写「共 18 个」。差异来自 `BAD_PATH`
//! （-32013，04 §2.7.2 裁定 2 从 QA 的 `PATH_INVALID` 独立出来）。本实现取表，
//! 取 19 个——少一个码会表现为"某类错误没地方报"，比多一个码贵得多。
//! 已作为契约偏差上报架构师（不是我自己改契约）。
//!
//! 本文件只留 `ErrorCode`；`Reason` 在 [`crate::reason`]、`data` 形状在
//! [`crate::error_data`]（G03：单文件 ≤300 行）。两处都在下面 re-export，
//! 所以 `use crate::errors::*` 仍能拿到全部三个类型 —— 调用点不用改。

pub use crate::error_data::{ErrorData, ErrorDetail};
pub use crate::reason::Reason;

/// 统一错误码。`code()` 与 `err()` 必须一一对应（04 §2.7）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorCode {
    ParseError,
    InvalidRequest,
    MethodNotFound,
    InvalidParams,
    Internal,
    SpawnFailed,
    Timeout,
    SandboxUnavailable,
    BwrapMissing,
    PathNotAllowed,
    SessionNotFound,
    InteropBlocked,
    PayloadTooLarge,
    Unsupported,
    IoError,
    ProtocolVersionMismatch,
    Busy,
    Cancelled,
    BadPath,
}

impl ErrorCode {
    /// JSON-RPC 整数码。
    pub fn code(self) -> i32 {
        match self {
            ErrorCode::ParseError => -32700,
            ErrorCode::InvalidRequest => -32600,
            ErrorCode::MethodNotFound => -32601,
            ErrorCode::InvalidParams => -32602,
            ErrorCode::Internal => -32603,
            ErrorCode::SpawnFailed => -32000,
            ErrorCode::Timeout => -32001,
            ErrorCode::SandboxUnavailable => -32002,
            ErrorCode::BwrapMissing => -32003,
            ErrorCode::PathNotAllowed => -32004,
            ErrorCode::SessionNotFound => -32005,
            ErrorCode::InteropBlocked => -32006,
            ErrorCode::PayloadTooLarge => -32007,
            ErrorCode::Unsupported => -32008,
            ErrorCode::IoError => -32009,
            ErrorCode::ProtocolVersionMismatch => -32010,
            ErrorCode::Busy => -32011,
            ErrorCode::Cancelled => -32012,
            ErrorCode::BadPath => -32013,
        }
    }

    /// 稳定码名（`data.err`）。适配器按它分支，不按整数分支。
    pub fn err(self) -> &'static str {
        match self {
            ErrorCode::ParseError => "PARSE_ERROR",
            ErrorCode::InvalidRequest => "INVALID_REQUEST",
            ErrorCode::MethodNotFound => "METHOD_NOT_FOUND",
            ErrorCode::InvalidParams => "INVALID_PARAMS",
            ErrorCode::Internal => "INTERNAL",
            ErrorCode::SpawnFailed => "SPAWN_FAILED",
            ErrorCode::Timeout => "TIMEOUT",
            ErrorCode::SandboxUnavailable => "SANDBOX_UNAVAILABLE",
            ErrorCode::BwrapMissing => "BWRAP_MISSING",
            ErrorCode::PathNotAllowed => "PATH_NOT_ALLOWED",
            ErrorCode::SessionNotFound => "SESSION_NOT_FOUND",
            ErrorCode::InteropBlocked => "INTEROP_BLOCKED",
            ErrorCode::PayloadTooLarge => "PAYLOAD_TOO_LARGE",
            ErrorCode::Unsupported => "UNSUPPORTED",
            ErrorCode::IoError => "IO_ERROR",
            ErrorCode::ProtocolVersionMismatch => "PROTOCOL_VERSION_MISMATCH",
            ErrorCode::Busy => "BUSY",
            ErrorCode::Cancelled => "CANCELLED",
            ErrorCode::BadPath => "BAD_PATH",
        }
    }

    /// 默认 `retryable`（04 §2.7 最后两列）。
    pub fn retryable(self) -> bool {
        matches!(
            self,
            ErrorCode::Timeout
                | ErrorCode::Busy
                | ErrorCode::SpawnFailed
                | ErrorCode::SessionNotFound
        )
    }

    /// 人类可读的默认 message。`data.detail` 里不许出现文件内容/env 值/token（04 §2.7 纪律 3）。
    pub fn default_message(self) -> &'static str {
        match self {
            ErrorCode::ParseError => "frame is not valid JSON",
            ErrorCode::InvalidRequest => "missing jsonrpc/method",
            ErrorCode::MethodNotFound => "unknown method",
            ErrorCode::InvalidParams => "invalid params",
            ErrorCode::Internal => "internal error",
            ErrorCode::SpawnFailed => "failed to start process",
            ErrorCode::Timeout => "backend could not produce a result",
            ErrorCode::SandboxUnavailable => "sandbox unavailable",
            ErrorCode::BwrapMissing => "bwrap missing or unusable",
            ErrorCode::PathNotAllowed => "path not allowed",
            ErrorCode::SessionNotFound => "session not found",
            ErrorCode::InteropBlocked => "windows interop blocked",
            ErrorCode::PayloadTooLarge => "payload too large",
            ErrorCode::Unsupported => "unsupported in this build",
            ErrorCode::IoError => "io error",
            ErrorCode::ProtocolVersionMismatch => "protocol version mismatch",
            ErrorCode::Busy => "too many in-flight ops",
            ErrorCode::Cancelled => "cancelled by client",
            ErrorCode::BadPath => "bad path",
        }
    }

    /// 从稳定码名反解（启动自检与测试用）。
    pub fn from_err(s: &str) -> Option<ErrorCode> {
        ErrorCode::all().iter().copied().find(|c| c.err() == s)
    }

    /// 全部码。启动时断言这张表与 `code()` 双向可映射（04 §2.7.2）。
    pub fn all() -> &'static [ErrorCode] {
        &[
            ErrorCode::ParseError,
            ErrorCode::InvalidRequest,
            ErrorCode::MethodNotFound,
            ErrorCode::InvalidParams,
            ErrorCode::Internal,
            ErrorCode::SpawnFailed,
            ErrorCode::Timeout,
            ErrorCode::SandboxUnavailable,
            ErrorCode::BwrapMissing,
            ErrorCode::PathNotAllowed,
            ErrorCode::SessionNotFound,
            ErrorCode::InteropBlocked,
            ErrorCode::PayloadTooLarge,
            ErrorCode::Unsupported,
            ErrorCode::IoError,
            ErrorCode::ProtocolVersionMismatch,
            ErrorCode::Busy,
            ErrorCode::Cancelled,
            ErrorCode::BadPath,
        ]
    }
}

// 本文件的断言已搬到 `tests_errors.rs`（G03：单文件 ≤300 行）。
// 搬家时未改动任何断言，只改了 `use super::*` → `use crate::errors::*`。
