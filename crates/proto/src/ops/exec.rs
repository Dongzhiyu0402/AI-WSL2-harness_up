//! `exec` op 的参数与结果（04 §2.2）。
//!
//! T0 只实现 `hello` / `exec`；`fs.*` 不在此定义 —— 不为未实现的 op 预留空壳（08 §3）。
//!
//! 三条纪律（违反即契约漂移）：
//! - 字段一律 `snake_case`（04 §2.7：混用 camelCase 会被 TS 自动转换掩盖）。
//! - **不存在 `allow_untrusted`**：D13 修订后跨边界写入不做执行层拦截，
//!   该字段是已作废方案的残留，实现里出现它会被 07 的 S04 反向断言判为漂移。
//! - `exec_class` 只是**审计标签**，不改变后端行为（04 §5.6）：
//!   后端看不见 Windows，替调用方决定平面等于两次猜测叠加。

use serde::{Deserialize, Serialize};

use crate::ops::NetMode;

/// 调用方给的执行参数。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ExecParams {
    pub argv: Vec<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,

    /// 键值对形式；出现 `WSL_INTEROP` / `WSLENV` 必须拒绝（`INVALID_PARAMS` +
    /// `reason:"env_forbidden"`），**不许静默忽略** —— 否则「清 WSL_INTEROP」那层有后门。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<Vec<(String, String)>>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stdin: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_bytes: Option<u64>,

    /// `true` 时走 `bash -lc`。T0 恒为 `false`。
    /// 04 §5.6 硬规则：`shell:true` 强制 `unknown` → host，要进 distro 必须显式给 `exec_class`。
    #[serde(default)]
    pub shell: bool,

    /// 审计标签：`host` | `distro` | `short` | `io_bulk` | `build` | `unknown`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exec_class: Option<String>,
}

/// 执行结果。
///
/// **命令失败不是 error**：非 0 退出码是正常结果（D16 / 04 §2.7 纪律 4）。
/// `TIMEOUT` 错误码只表示「后端产不出结果」，超时本身用 `timed_out` 字段表达。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ExecResult {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,

    /// 真实总字节数。截断或走 spill 也要给（04 §2.7.1），
    /// 否则调用方无法判断「我看到的 1 MiB 是全部还是前 1 MiB」。
    pub stdout_len: u64,
    pub stderr_len: u64,

    pub timed_out: bool,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<String>,

    /// 本次实际生效的沙箱姿态。
    pub sandbox: ExecSandbox,
}

/// 沙箱姿态。`degraded = true` 时调用方**不得**宣称沙箱完整（04 §4.6.3）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ExecSandbox {
    /// `full` | `partial-interop`。开启 interop 时**必须**是 `partial-interop`。
    pub level: String,
    pub degraded: bool,
    pub net: NetMode,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_params_deserialize_minimal() {
        let p: ExecParams = serde_json::from_str(r#"{"argv":["true"]}"#).expect("params");
        assert_eq!(p.argv, vec!["true".to_string()]);
        assert!(p.cwd.is_none());
        assert!(!p.shell, "shell 默认必须为 false");
        assert!(p.exec_class.is_none());
    }

    #[test]
    fn exec_params_roundtrip_keeps_snake_case() {
        let p = ExecParams {
            argv: vec!["tar".into(), "-cf".into(), "out.tar".into(), ".".into()],
            cwd: Some("/home/aries/l4repo".into()),
            env: None,
            stdin: None,
            timeout_ms: Some(120_000),
            max_output_bytes: Some(1_048_576),
            shell: false,
            exec_class: Some("io_bulk".into()),
        };
        let s = serde_json::to_string(&p).expect("serialize");
        assert!(s.contains("\"timeout_ms\""), "字段名必须是 snake_case");
        assert!(!s.contains("timeoutMs"));
        assert!(!s.contains("allow_untrusted"), "已作废字段不许复活");
    }

    #[test]
    fn nonzero_exit_is_a_result_not_an_error() {
        let r = ExecResult {
            exit_code: 1,
            stdout: String::new(),
            stderr: "No such file or directory".into(),
            stdout_len: 0,
            stderr_len: 25,
            timed_out: false,
            signal: None,
            sandbox: ExecSandbox {
                level: "full".into(),
                degraded: false,
                net: NetMode::Isolated,
            },
        };
        let s = serde_json::to_string(&r).expect("serialize");
        assert!(s.contains("\"exit_code\":1"));
        assert!(!s.contains("\"error\""), "命令失败不得包装成 error");
    }
}
