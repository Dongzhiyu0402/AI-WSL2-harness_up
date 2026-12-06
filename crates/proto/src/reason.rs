//! `data.reason` 枚举（04 §2.7.1）。
//!
//! 从 `errors.rs` 拆出来的唯一原因：G03 单文件 ≤300 行。**内容逐字搬家**，
//! 未改动任何变体名或字符串——QA 按这些字符串写断言，名字一旦发出去就不能改。
//!
//! 为什么必须独立于 `err`：`err` 决定"该找谁修"，`reason` 决定"具体修哪一处"。
//! 最典型的一条是 `uid_not_mapped`（bwrap 参数不兼容）与 `uid_mapping_mismatch`
//! （映射不对）——**修法完全不同，合并就把可诊断性丢了**。

use serde::ser::{Serialize, Serializer};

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
