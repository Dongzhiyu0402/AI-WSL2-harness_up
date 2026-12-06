//! A10 断言：**在宿主侧**判定 uid 映射（04 §4.6.0 / D29 路线 B）。
//!
//! 判据只有一条无歧义的路（不看任何 `uid_map` 文本）：
//! 1. 沙箱内写一个文件并报 `id -u`；
//! 2. 宿主侧断言 `stat(f).st_uid == geteuid()` **且** `read(in_id) == geteuid()`。
//!
//! 两条都要：`st_uid` 证明"写出去的字节归谁"，`id -u` 证明"进程自己以为是谁"。
//! 只测一条会漏掉"看起来对但走了中间 ns"的情形。
//!
//! 探针必须用**与 exec 同一个** argv 构造函数（`sandbox::build_probe_argv`），
//! 否则测的是另一个沙箱（04 §4.6.0.1.1 的 C1）。
//!
//! 本文件只做"执行 + 读回文件"，判定本身在 `sandbox::evaluate_a10`（纯函数、可穷举）。

use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::Duration;

use proto::{ErrorCode, ErrorData, ErrorDetail};
use sandbox::{
    a10_spec, build_probe_argv_with_layout, evaluate_a10, CallerIdentity, HostLayout, ProbeSpec,
    UidAssertOutcome,
};

use crate::bwrap::PinnedBwrap;
use crate::spawn;

/// 探针超时。它在沙箱内只做两条 shell 内置动作，10 s 是"卡死了"与"慢"的分界。
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// 跑一次 A10，返回判定结果（不返回错误码——reason 的映射见 [`to_error`]）。
///
/// `scratch` 必须是宿主与沙箱都可见的中转目录（`$XDG_STATE_HOME/wslbridge/scratch/<id>`）；
/// `cwd` 是探针的工作目录，必须存在且**不能是 `/`**。
pub fn run_uid_assert(
    pinned: &PinnedBwrap,
    caller: CallerIdentity,
    layout: &HostLayout,
    scratch: &Path,
    cwd: &Path,
) -> UidAssertOutcome {
    let scratch_str = scratch.to_string_lossy().into_owned();
    let spec = a10_spec(&scratch_str);

    if let Err(e) = std::fs::create_dir_all(&spec.dir) {
        return UidAssertOutcome::ReadFailed {
            raw: format!("cannot create probe dir {}: {e}", spec.dir),
        };
    }

    // 清掉上一次残留。不清的话，一个失败的重跑会读到上次的 in_id，
    // 把"根本没写出来"误判成 PASS —— 这是最坏的假绿。
    if let Err(e) = clear(&spec.in_id_file) {
        return UidAssertOutcome::ReadFailed {
            raw: format!("cannot clear stale {}: {e}", spec.in_id_file),
        };
    }
    if let Err(e) = clear(&spec.owner_file) {
        return UidAssertOutcome::ReadFailed {
            raw: format!("cannot clear stale {}: {e}", spec.owner_file),
        };
    }

    let probe = ProbeSpec {
        cwd: cwd.to_string_lossy().into_owned(),
        scratch: scratch_str,
    };
    // 与 exec 用同一个构造入口（C1）。布局显式传入而不是让 sandbox 用默认值：
    // 探针必须和 exec 看到**同一份**挂载表，否则测的是另一个沙箱。
    let argv = build_probe_argv_with_layout(&pinned.path, caller.uid, caller.gid, &probe, layout);

    let outcome = match spawn::run(&argv, None, PROBE_TIMEOUT, proto::MAX_INLINE_BYTES) {
        Ok(o) => o,
        Err(e) => {
            return UidAssertOutcome::ReadFailed {
                raw: format!("cannot run A10 probe: {e}"),
            }
        }
    };

    if outcome.timed_out {
        return UidAssertOutcome::ReadFailed {
            raw: "A10 probe timed out (bwrap hung)".to_string(),
        };
    }

    let in_id_text = match std::fs::read_to_string(&spec.in_id_file) {
        Ok(t) => t,
        Err(e) => {
            // 带上探针自己的 stderr：区分"bwrap 起不来"与"脚本写失败"全靠它
            let stderr = spawn::diagnostic_text(&outcome.stderr);
            return UidAssertOutcome::ReadFailed {
                raw: format!(
                    "cannot read {}: {e}; probe exit={:?}; stderr={}",
                    spec.in_id_file,
                    outcome.exit_code,
                    stderr.trim()
                ),
            };
        }
    };

    let host_owner = match std::fs::metadata(&spec.owner_file) {
        Ok(meta) => meta.uid(),
        Err(e) => {
            let stderr = spawn::diagnostic_text(&outcome.stderr);
            return UidAssertOutcome::ReadFailed {
                raw: format!(
                    "cannot stat {}: {e}; probe exit={:?}; stderr={}",
                    spec.owner_file,
                    outcome.exit_code,
                    stderr.trim()
                ),
            };
        }
    };

    evaluate_a10(host_owner, &in_id_text, caller.uid)
}

/// 删一个文件；不存在算成功。
fn clear(path: &str) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// A10 失败 → `SANDBOX_UNAVAILABLE` + **分开的** reason（D29 / 04 §2.7.1）。
///
/// 必须分开报的两个：
/// - `uid_not_mapped`：沙箱内变成 `65534`(nobody) → 是 bwrap 参数/版本问题；
/// - `uid_mapping_mismatch`：属主不符 → 是映射问题。
/// 合并成一个码会让用户查错方向（这两者的修法完全不同）。
pub fn to_error(outcome: &UidAssertOutcome) -> Option<ErrorData> {
    let reason = outcome.reason()?;

    // 直接把四个诊断字段算出来再一次性构造 detail：
    // 先 `default()` 再逐字段赋值会被 clippy::field_reassign_with_default 拦。
    let (host_owner, inside_uid, expected, hint) = match outcome {
        UidAssertOutcome::OwnerMismatch {
            host_owner,
            expected,
        } => (Some(*host_owner), None, Some(expected.to_string()), None),
        UidAssertOutcome::InsideMismatch {
            inside_uid,
            expected,
        } => (
            None,
            Some(inside_uid.to_string()),
            Some(expected.to_string()),
            None,
        ),
        UidAssertOutcome::NotMapped { inside_uid } => {
            (None, Some(inside_uid.to_string()), None, None)
        }
        UidAssertOutcome::ReadFailed { raw } => (None, None, None, Some(raw.clone())),
        UidAssertOutcome::Pass { .. } => return None,
    };

    let detail = ErrorDetail {
        failed_assert: Some("A10".to_string()),
        host_owner,
        inside_uid,
        expected,
        hint,
        ..Default::default()
    };

    let mut err = ErrorData::new(ErrorCode::SandboxUnavailable)
        .reason(reason)
        .message(outcome.describe());
    err.detail = detail;
    Some(err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pass_produces_no_error() {
        let outcome = UidAssertOutcome::Pass { inside_uid: 1000 };
        assert!(to_error(&outcome).is_none());
    }

    #[test]
    fn nobody_maps_to_uid_not_mapped() {
        // S3b：这一条与下面那条必须**不同**，否则用户查错方向
        let outcome = UidAssertOutcome::NotMapped { inside_uid: 65534 };
        let e = to_error(&outcome).expect("必须报错");
        assert_eq!(e.err, "SANDBOX_UNAVAILABLE");
        assert_eq!(e.reason, Some(proto::Reason::UidNotMapped));
        assert_eq!(e.detail.inside_uid.as_deref(), Some("65534"));
        assert!(!e.retryable, "环境问题不可重试");
    }

    #[test]
    fn wrong_owner_maps_to_uid_mapping_mismatch() {
        let outcome = UidAssertOutcome::OwnerMismatch {
            host_owner: 0,
            expected: 1000,
        };
        let e = to_error(&outcome).expect("必须报错");
        assert_eq!(e.reason, Some(proto::Reason::UidMappingMismatch));
        assert_eq!(e.detail.host_owner, Some(0));
        assert_eq!(e.detail.expected.as_deref(), Some("1000"));
    }

    #[test]
    fn read_failure_keeps_the_diagnostic_line() {
        let outcome = UidAssertOutcome::ReadFailed {
            raw: "cannot read x: No such file".to_string(),
        };
        let e = to_error(&outcome).expect("必须报错");
        assert_eq!(e.reason, Some(proto::Reason::EscapeAssertionFailed));
        assert_eq!(
            e.detail.hint.as_deref(),
            Some("cannot read x: No such file")
        );
    }
}
