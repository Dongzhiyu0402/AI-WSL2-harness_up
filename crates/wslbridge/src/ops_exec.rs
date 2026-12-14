//! `exec` 的装配 + 参数预检（04 §2.2）。
//!
//! **预检必须在 spawn 之前做完**：不预检的话，内核会以 `E2BIG` 打回，而我们只能把它
//! 映射成 `SPAWN_FAILED` —— 那会让调用方以为是环境问题去查发行版，实际是自己参数写大了。
//! "把调用方的错归因成环境问题，是最贵的错误"（04 §2.2）。
//!
//! 边界语义：**恰好等于上限必须成功**，所以这里全部用 `>`，不用 `>=`。

use serde_json::Value;

use proto::{
    ErrorCode, ErrorData, ExecParams, Reason, MAX_ARGV_COUNT, MAX_ARGV_STRLEN,
    MAX_ENV_COUNT, MAX_MAX_OUTPUT_BYTES, MAX_STDIN_INLINE_BYTES, MAX_TIMEOUT_MS,
    MIN_MAX_OUTPUT_BYTES, MIN_TIMEOUT_MS, PATH_MAX,
};
use execops::ExecRequest;

use crate::app::App;

/// 调用方**永远不许**注入的两个变量（04 §2.2）。静默忽略会被误判成"设了就该生效"。
const FORBIDDEN_ENV: [&str; 2] = ["WSL_INTEROP", "WSLENV"];

pub fn handle(app: &App, params: &Value) -> Result<Value, Box<ErrorData>> {
    let parsed: ExecParams = serde_json::from_value(params.clone())
        .map_err(|e| invalid("params", format!("exec params: {e}")))?;

    validate(app, &parsed)?;

    // 沙箱不可用 → 一次都不 spawn（D08 fail-closed），返回与 hello 相同的错误。
    let ready = app.readiness.as_ref().map_err(|e| e.clone())?;

    // 显式挂载：必须在 spawn 前全部校验完（越界/覆盖系统目录/写权限都要在这里拦）。
    let mounts = crate::mounts::mount_plan(
        &app.allow,
        app.allow.home(),
        parsed.mounts.as_deref().unwrap_or(&[]),
    )?;

    let req = ExecRequest {
        pinned: &ready.bwrap,
        caller: app.caller,
        layout: &app.layout,
        params: &parsed,
        net: app.net,
        sandbox_level: ready.level,
        etc_binds: &ready.etc.binds,
        mounts: &mounts,
    };

    let result = execops::exec(&req)?;
    serde_json::to_value(&result).map_err(|e| internal(format!("serialize exec: {e}")))
}

fn validate(app: &App, p: &ExecParams) -> Result<(), Box<ErrorData>> {
    if p.argv.is_empty() {
        return Err(invalid("argv", "argv must contain at least one element".into()));
    }
    if p.argv.len() > MAX_ARGV_COUNT {
        return Err(too_large(
            Reason::ArgvCount,
            format!("argv has {} elements, limit is {MAX_ARGV_COUNT}", p.argv.len()),
        ));
    }

    let mut total: u64 = 0;
    for arg in &p.argv {
        if arg.len() > MAX_ARGV_STRLEN {
            return Err(too_large(
                Reason::ArgvLen,
                format!("one argv element is {} bytes, limit is {MAX_ARGV_STRLEN}", arg.len()),
            ));
        }
        total += arg.len() as u64;
    }

    if let Some(env) = &p.env {
        if env.len() > MAX_ENV_COUNT {
            return Err(too_large(
                Reason::EnvCount,
                format!("env has {} entries, limit is {MAX_ENV_COUNT}", env.len()),
            ));
        }
        for (k, v) in env {
            if !valid_env_key(k) {
                return Err(invalid(
                    "env",
                    format!("invalid env key {k:?}: must match [A-Za-z_][A-Za-z0-9_]*"),
                ));
            }
            if FORBIDDEN_ENV.contains(&k.as_str()) {
                // 不静默忽略：否则调用方会以为"我设了它就该生效"，
                // 然后在 interop:"off" 下误判自己的命令为什么跑不了 Windows 程序。
                return Err(Box::new(
                    ErrorData::new(ErrorCode::InvalidParams)
                        .reason(Reason::EnvForbidden)
                        .field("env")
                        .message(format!("env key {k} must never be set by the caller")),
                ));
            }
            total += (k.len() + v.len()) as u64;
        }
    }

    let cap = app.limits.max_argv_total;
    if total > cap {
        return Err(too_large(
            Reason::ArgvTotal,
            format!(
                "argv+env totals {total} bytes, limit is {cap} = min(1 MiB, RLIMIT_STACK/4)"
            ),
        ));
    }

    if let Some(stdin) = &p.stdin {
        if stdin.len() > MAX_STDIN_INLINE_BYTES {
            return Err(too_large(
                Reason::Field,
                format!(
                    "inline stdin is {} bytes, limit is {MAX_STDIN_INLINE_BYTES}; write it to a file instead",
                    stdin.len()
                ),
            ));
        }
    }

    if let Some(t) = p.timeout_ms {
        if !(MIN_TIMEOUT_MS..=MAX_TIMEOUT_MS).contains(&t) {
            return Err(invalid(
                "timeout_ms",
                format!("timeout_ms must be in [{MIN_TIMEOUT_MS}, {MAX_TIMEOUT_MS}], got {t}"),
            ));
        }
    }

    if let Some(m) = p.max_output_bytes {
        if !(MIN_MAX_OUTPUT_BYTES..=MAX_MAX_OUTPUT_BYTES).contains(&m) {
            return Err(invalid(
                "max_output_bytes",
                format!(
                    "max_output_bytes must be in [{MIN_MAX_OUTPUT_BYTES}, {MAX_MAX_OUTPUT_BYTES}], got {m}"
                ),
            ));
        }
    }

    if p.shell {
        // T0 不做 `-lc`：它会 source 用户 profile，而沙箱内可写的 profile 是持久化通道（04 §2.2）。
        return Err(Box::new(
            ErrorData::new(ErrorCode::Unsupported)
                .reason(Reason::NotImplementedInT0)
                .field("shell")
                .message("shell:true is not implemented in M1-T0"),
        ));
    }

    if let Some(cwd) = &p.cwd {
        if cwd.contains('\0') {
            return Err(Box::new(
                ErrorData::new(ErrorCode::BadPath).reason(Reason::NulByte).field("cwd"),
            ));
        }
        if cwd.len() > PATH_MAX {
            return Err(Box::new(
                ErrorData::new(ErrorCode::BadPath).reason(Reason::TooLong).field("cwd"),
            ));
        }
        if !cwd.starts_with('/') {
            return Err(Box::new(
                ErrorData::new(ErrorCode::PathNotAllowed)
                    .reason(Reason::RelativeWithoutCwd)
                    .field("cwd")
                    .message("cwd must be an absolute distro path in M1-T0"),
            ));
        }
        if is_mnt(cwd) {
            return Err(interop_blocked("cwd"));
        }
    }

    if let Some(first) = p.argv.first() {
        // 04 §9 步 8：执行 Windows 二进制 → INTEROP_BLOCKED（设计意图，不是故障）。
        if is_mnt(first) {
            return Err(interop_blocked("argv"));
        }
    }

    Ok(())
}

/// `/mnt` 与 `/mnt/...`。这是**字符串**前缀判断（不是路径包含关系），
/// 所以 `/mntfoo` 不会命中。
fn is_mnt(path: &str) -> bool {
    path == "/mnt" || path.starts_with("/mnt/")
}

fn valid_env_key(key: &str) -> bool {
    let mut chars = key.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn interop_blocked(field: &str) -> Box<ErrorData> {
    Box::new(
        ErrorData::new(ErrorCode::InteropBlocked)
            .field(field)
            .message("windows interop is off by design: /mnt is not mounted inside the sandbox"),
    )
}

fn too_large(reason: Reason, msg: String) -> Box<ErrorData> {
    Box::new(
        ErrorData::new(ErrorCode::PayloadTooLarge)
            .reason(reason)
            .message(msg),
    )
}

fn invalid(field: &str, msg: String) -> Box<ErrorData> {
    Box::new(
        ErrorData::new(ErrorCode::InvalidParams)
            .field(field)
            .message(msg),
    )
}

fn internal(msg: String) -> Box<ErrorData> {
    Box::new(ErrorData::new(ErrorCode::Internal).message(msg))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_key_grammar() {
        assert!(valid_env_key("PATH"));
        assert!(valid_env_key("_x1"));
        assert!(!valid_env_key(""));
        assert!(!valid_env_key("1ABC"));
        assert!(!valid_env_key("A-B"));
        assert!(!valid_env_key("A B"));
    }

    #[test]
    fn mnt_prefix_is_not_a_loose_string_match() {
        assert!(is_mnt("/mnt"));
        assert!(is_mnt("/mnt/c"));
        assert!(!is_mnt("/mntfoo"));
        assert!(!is_mnt("/home/mnt/x"));
    }
}
