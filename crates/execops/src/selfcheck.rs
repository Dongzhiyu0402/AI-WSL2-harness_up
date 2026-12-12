//! F2 自检：bwrap 存在但**真的建不出 user namespace**（04 §4.7 F2）。
//!
//! 为什么单独做一次自检，而不是"等第一次 exec 失败再说"：
//! F1 只说"bwrap 在且版本对"，F2 说的是"内核允许非特权进程建 userns"。
//! 后者失败时 bwrap 会以非 0 退出，而如果等到第一次真实 exec 才发现，
//! 用户看到的是"命令跑不了"，归因不到"沙箱建不起来"。
//!
//! **不用 `--ro-bind / /`**（04 §4.7 的示例写法）：全盘 bind 会把 `/mnt/c`
//! 带进沙箱，而 ro-bind 不阻断 `execve` —— 那正是 D21 否决过的方案（已记录为 D40）。
//! 这里改为复用 exec 的同一个构造函数、只跑一条 `/usr/bin/true`：
//! 测的是"我们的沙箱能不能起来"，而不是"另一个更宽松的沙箱能不能起来"。

use std::time::Duration;

use proto::{ErrorCode, ErrorData, ExecParams, Reason};
use sandbox::{build_argv_full, CallerIdentity, HostLayout};

use crate::bwrap::PinnedBwrap;
use crate::spawn;
use crate::ErrorResult;

/// 沙箱内用来验证"能起来"的命令。绝对路径：`--clearenv` 之后没有 PATH。
const PROBE_COMMAND: &str = "/usr/bin/true";

/// 返回 `Ok(())` 表示硬开关可用；`Err` 是 `SANDBOX_UNAVAILABLE` + `bwrap_start_failed`。
pub fn f2_hard_switch(
    pinned: &PinnedBwrap,
    caller: CallerIdentity,
    layout: &HostLayout,
) -> ErrorResult<()> {
    let params = ExecParams {
        argv: vec![PROBE_COMMAND.to_string()],
        // cwd 必须是真实存在且**不是 `/`** 的目录：`/` 会被当作可写根绑进去（见 sandbox 的守卫）。
        cwd: Some("/".to_string()),
        env: None,
        stdin: None,
        timeout_ms: Some(10_000),
        max_output_bytes: Some(8192),
        shell: false,
        mounts: None,
        exec_class: None,
    };

    let argv = build_argv_full(
        &pinned.path,
        caller.uid,
        caller.gid,
        &params,
        proto::ops::NetMode::Isolated,
        layout,
    );

    let outcome = spawn::run(&argv, None, Duration::from_secs(10), 8192).map_err(|e| {
        unavailable(
            format!("cannot spawn bwrap with hard-switch flags: {e} (userns may be disabled)"),
            Some("检查 kernel.apparmor_restrict_unprivileged_userns 与 user.max_user_namespaces"),
        )
    })?;

    if outcome.timed_out {
        return Err(unavailable(
            "sandbox self-check timed out after 10s; bwrap is hung, not merely failing".to_string(),
            None,
        ));
    }

    if outcome.exit_code != Some(0) {
        let stderr = spawn::diagnostic_text(&outcome.stderr);
        return Err(unavailable(
            format!(
                "bwrap exited {:?} with hard-switch flags; stderr: {}",
                outcome.exit_code,
                stderr.trim()
            ),
            Some("这是 F2：bwrap 存在但建不出 user namespace，不是 bwrap 没装"),
        ));
    }

    Ok(())
}

/// 构造 `SANDBOX_UNAVAILABLE` + `bwrap_start_failed`（`Box` 见 [`crate::ErrorResult`]）。
fn unavailable(message: String, hint: Option<&str>) -> Box<ErrorData> {
    let mut e = ErrorData::new(ErrorCode::SandboxUnavailable)
        .reason(Reason::BwrapStartFailed)
        .message(message);
    if let Some(h) = hint {
        e = e.hint(h);
    }
    Box::new(e)
}
