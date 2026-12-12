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

    /// **显式挂载**（04 §4.3 的 opt-in）。沙箱默认只挂 `cwd`，所以 `cargo`/`npm` 装在
    /// `$HOME` 里时沙箱内看不到它；要跑构建必须在这里显式加挂，而不是默认放开整份 `$HOME`
    /// ——`$HOME` 里有 `~/.ssh`、`~/.gnupg`，默认挂等于把私钥交给沙箱里的进程。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mounts: Option<Vec<MountSpec>>,
}

/// 一次显式挂载。`src` 必须过 allowlist；`dst` 只允许落在 `$HOME` 之下。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct MountSpec {
    /// 宿主路径（必须能通过 allowlist 判定）。
    pub src: String,
    /// 沙箱内目标路径（绝对路径）。缺省等于 `src`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dst: Option<String>,
    /// `ro` | `rw`。默认 `ro`：**写权限要显式要**。
    #[serde(default = "default_mount_mode")]
    pub mode: String,
}

fn default_mount_mode() -> String {
    "ro".to_string()
}

/// 捕获字节的表示方式。
///
/// **做成枚举而不是 `String`，是为了让 `"lossy"` 在编译期就不可能出现**：
/// 04 §2.3 要求"绝不静默替换非法字节"，而 `from_utf8_lossy` 正是静默替换。
/// 用 `String` 时总有下一个人会为了"少一次 base64"塞进 `"lossy"`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PayloadEncoding {
    /// 合法 UTF-8，`stdout`/`stderr` 里是原字符串。
    Utf8,
    /// 非 UTF-8，`stdout`/`stderr` 里是**原始字节的 base64**。
    Base64,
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

    /// `utf8` | `base64`（见 [`PayloadEncoding`]）。两条流各自独立判定。
    pub stdout_encoding: PayloadEncoding,
    pub stderr_encoding: PayloadEncoding,

    /// 真实总字节数。截断或走 spill 也要给（04 §2.7.1），
    /// 否则调用方无法判断「我看到的 1 MiB 是全部还是前 1 MiB」。
    pub stdout_len: u64,
    pub stderr_len: u64,

    /// 捕获量 < 真实总量时为 `true`。**与 `stdout_len` 正交**：
    /// 一个说"有没有被截"，一个说"一共多少"。
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,

    pub timed_out: bool,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<String>,

    /// 从 spawn 成功到 wait 返回的墙钟毫秒。**不含**排队与序列化时间
    /// （那是另一件事：把它们混进来会让 T0 的数字无法归因）。
    pub duration_ms: u64,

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
            mounts: None,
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
            stdout_encoding: PayloadEncoding::Utf8,
            stderr_encoding: PayloadEncoding::Utf8,
            stdout_len: 0,
            stderr_len: 25,
            stdout_truncated: false,
            stderr_truncated: false,
            timed_out: false,
            signal: None,
            duration_ms: 812,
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

    #[test]
    fn encoding_field_serializes_as_utf8_or_base64_only() {
        // 枚举锁死取值：`"lossy"` 在类型层面就不存在（04 §2.3）
        assert_eq!(
            serde_json::to_string(&PayloadEncoding::Utf8).expect("ser"),
            "\"utf8\""
        );
        assert_eq!(
            serde_json::to_string(&PayloadEncoding::Base64).expect("ser"),
            "\"base64\""
        );
    }

    #[test]
    fn truncation_and_true_length_are_independent_fields() {
        // 一个说"有没有被截"，一个说"一共多少"；合并任何一个都会丢信息
        let r = ExecResult {
            exit_code: 0,
            stdout: "x".repeat(1024),
            stderr: String::new(),
            stdout_encoding: PayloadEncoding::Utf8,
            stderr_encoding: PayloadEncoding::Utf8,
            stdout_len: 200_000,
            stderr_len: 0,
            stdout_truncated: true,
            stderr_truncated: false,
            timed_out: false,
            signal: None,
            duration_ms: 3,
            sandbox: ExecSandbox {
                level: "full".into(),
                degraded: false,
                net: NetMode::Isolated,
            },
        };
        let s = serde_json::to_string(&r).expect("serialize");
        assert!(s.contains("\"stdout_len\":200000"));
        assert!(s.contains("\"stdout_truncated\":true"));
    }
}
