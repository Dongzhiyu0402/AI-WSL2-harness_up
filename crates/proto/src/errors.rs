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

use serde::ser::{Serialize, Serializer};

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

/// 细分原因（`data.reason`）。QA 按这些字符串写断言，所以名字一旦发出去就不能改。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    // ---- 沙箱 F1/F2/F3 ----
    NotFound,
    NotExecutable,
    VersionCheckFailed,
    VersionTooOld,
    BwrapStartFailed,
    EscapeAssertionFailed,
    UsernsUnavailable,
    ApparmorUsernsRestricted,
    UidMapIdentity,
    UidNotMapped,
    UidMappingMismatch,
    InteropResidual,
    // ---- 路径 ----
    OutsideAllowlist,
    SymlinkEscape,
    PlaneWin32,
    OtherDistro,
    UncUnsupported,
    RelativeWithoutCwd,
    Ambiguous,
    PolicyDeny,
    NulByte,
    InvalidUtf16,
    TooLong,
    Empty,
    // ---- 参数上限 ----
    Frame,
    /// JSON 嵌套深度超 64（架构师签发）。
    /// **不许用 `frame`**：`frame` 是「字节数超 16 MiB」，修法是分片；
    /// 深度超限几乎总是调用方 schema 写错，修法是改适配器。两者混用会让用例分不清该改哪。
    Depth,
    Field,
    ArgvLen,
    ArgvCount,
    ArgvTotal,
    EnvCount,
    EnvForbidden,
    TtyUnsupported,
    // ---- 并发 ----
    InflightLimit,
    // ---- IO ----
    EtagMismatch,
    NoParent,
    NotRegular,
    // ---- 连接 ----
    SessionLost,
    // ---- T0 未实现（大声失败，不静默降级）----
    NotImplementedInT0,
}

impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Reason::NotFound => "not_found",
            Reason::NotExecutable => "not_executable",
            Reason::VersionCheckFailed => "version_check_failed",
            Reason::VersionTooOld => "version_too_old",
            Reason::BwrapStartFailed => "bwrap_start_failed",
            Reason::EscapeAssertionFailed => "escape_assertion_failed",
            Reason::UsernsUnavailable => "userns_unavailable",
            Reason::ApparmorUsernsRestricted => "apparmor_userns_restricted",
            Reason::UidMapIdentity => "uid_map_identity",
            Reason::UidNotMapped => "uid_not_mapped",
            Reason::UidMappingMismatch => "uid_mapping_mismatch",
            Reason::InteropResidual => "interop_residual",
            Reason::OutsideAllowlist => "outside_allowlist",
            Reason::SymlinkEscape => "symlink_escape",
            Reason::PlaneWin32 => "plane_win32",
            Reason::OtherDistro => "other_distro",
            Reason::UncUnsupported => "unc_unsupported",
            Reason::RelativeWithoutCwd => "relative_without_cwd",
            Reason::Ambiguous => "ambiguous",
            Reason::PolicyDeny => "policy_deny",
            Reason::NulByte => "nul_byte",
            Reason::InvalidUtf16 => "invalid_utf16",
            Reason::TooLong => "too_long",
            Reason::Empty => "empty",
            Reason::Frame => "frame",
            Reason::Depth => "depth",
            Reason::Field => "field",
            Reason::ArgvLen => "argv_len",
            Reason::ArgvCount => "argv_count",
            Reason::ArgvTotal => "argv_total",
            Reason::EnvCount => "env_count",
            Reason::EnvForbidden => "env_forbidden",
            Reason::TtyUnsupported => "tty",
            Reason::InflightLimit => "inflight_limit",
            Reason::EtagMismatch => "etag_mismatch",
            Reason::NoParent => "no_parent",
            Reason::NotRegular => "not_regular",
            Reason::SessionLost => "session_lost",
            Reason::NotImplementedInT0 => "not_implemented_in_t0",
        }
    }
}

impl Serialize for Reason {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

/// `data.detail`。允许为空的字段一律 `Option` 且不序列化。
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct ErrorDetail {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failed_assert: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub errno: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deny_rule: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_owner: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inside_uid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected: Option<String>,
}

/// `error.data` — 唯一规范形状（04 §2.7.2 裁定 3）。
#[derive(Debug, Clone, serde::Serialize)]
pub struct ErrorData {
    pub err: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<Reason>,
    pub message: String,
    pub detail: ErrorDetail,
    pub retryable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub op: Option<String>,
}

impl ErrorData {
    pub fn new(code: ErrorCode) -> Self {
        ErrorData {
            err: code.err().to_string(),
            reason: None,
            message: code.default_message().to_string(),
            detail: ErrorDetail::default(),
            retryable: code.retryable(),
            op: None,
        }
    }

    pub fn with_reason(code: ErrorCode, reason: Reason) -> Self {
        let mut e = ErrorData::new(code);
        e.reason = Some(reason);
        e
    }

    pub fn reason(mut self, reason: Reason) -> Self {
        self.reason = Some(reason);
        self
    }

    pub fn message(mut self, msg: impl Into<String>) -> Self {
        self.message = msg.into();
        self
    }

    pub fn op(mut self, op: &str) -> Self {
        self.op = Some(op.to_string());
        self
    }

    pub fn field(mut self, field: &str) -> Self {
        self.detail.field = Some(field.to_string());
        self
    }

    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.detail.hint = Some(hint.into());
        self
    }

    pub fn code(&self) -> i32 {
        ErrorCode::from_err(&self.err)
            .map(|c| c.code())
            .unwrap_or(ErrorCode::Internal.code())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 04 §2.7 的表有 19 行（D16 写 18）。这里把差异钉在测试里，
    /// 让"少实现了一个码"这件事不可能悄悄发生。
    #[test]
    fn error_table_has_19_codes() {
        assert_eq!(ErrorCode::all().len(), 19);
    }

    #[test]
    fn codes_and_names_round_trip() {
        for c in ErrorCode::all() {
            assert_eq!(ErrorCode::from_err(c.err()), Some(*c), "{}", c.err());
            assert!(!c.err().is_empty());
            assert!(!c.default_message().is_empty());
        }
    }

    #[test]
    fn codes_are_unique() {
        let mut codes: Vec<i32> = ErrorCode::all().iter().map(|c| c.code()).collect();
        codes.sort_unstable();
        let before = codes.len();
        codes.dedup();
        assert_eq!(codes.len(), before, "整数码有重复");
    }

    #[test]
    fn jsonrpc_standard_codes_are_standard() {
        assert_eq!(ErrorCode::ParseError.code(), -32700);
        assert_eq!(ErrorCode::MethodNotFound.code(), -32601);
        assert_eq!(ErrorCode::InvalidParams.code(), -32602);
    }

    #[test]
    fn error_data_serializes_err_and_reason_as_strings() {
        let e = ErrorData::with_reason(ErrorCode::SandboxUnavailable, Reason::UidMappingMismatch);
        let v = serde_json::to_value(&e).expect("serialize");
        assert_eq!(v["err"], "SANDBOX_UNAVAILABLE");
        assert_eq!(v["reason"], "uid_mapping_mismatch");
        assert_eq!(v["retryable"], false);
        assert_eq!(e.code(), -32002);
    }
}
