//! `hello` op：握手与能力上报（04 §2.1 / §2.2）。
//!
//! `hello` 是适配器做**本地分流决策**的唯一依据（04 §5.6）：
//! 报不出实测比值的字段一律给 `null`，调用方必须按 `host` 处理 ——
//! **不许后端填估计值**（X10：`distro_p50_ms` 出现估计值即 FAIL）。

use serde::{Deserialize, Serialize};

use crate::limits::{
    MAX_ARGV_COUNT, MAX_ARGV_STRLEN, MAX_CHUNK_BYTES, MAX_ENV_COUNT, MAX_FRAME_BYTES,
    MAX_INLINE_BYTES,
};
use crate::ops::NetMode;

/// 协议版本。主版本不符 → `PROTOCOL_VERSION_MISMATCH` 并**主动关连接**：
/// 不同版本的 op 语义可能相反，硬跑比不跑更危险。
pub const PROTO_VERSION: &str = "wslbridge/1";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct HelloParams {
    /// 调用方报的协议版本，缺省按当前版本处理。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proto: Option<String>,
    /// 适配器标识（`workbuddy` / `qoder` / `codex`…），只用于日志与审计。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct HelloResult {
    pub proto: String,
    /// 本构建**真的实现**了的 op 名（`exec` / `route.resolve` / `fs.read` / `fs.list`）。
    /// 适配器据此在本地就拦住不支持的调用，而不是发过来吃一个 `METHOD_NOT_FOUND`。
    /// 少登记一个 = 调用方以为不可用；多登记一个 = 假成功。
    pub capabilities: Vec<String>,
    pub backend: BackendInfo,
    pub distro: DistroInfo,
    pub sandbox: SandboxInfo,
    pub limits: LimitsInfo,
    pub assertions: Assertions,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct BackendInfo {
    pub name: String,
    pub version: String,
    pub build_profile: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_sha: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct DistroInfo {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_id: Option<String>,
    pub kernel: String,
    pub arch: String,
    pub wsl_version: u32,
}

/// bwrap 的解析结果。`path` 必须是启动时 realpath 钉死后的绝对路径（D28）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct BwrapInfo {
    pub path: String,
    /// `config` | `distro-default` | `path` —— 命中 D28 三级解析的哪一级。
    pub resolved_by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub setuid: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct SandboxInfo {
    /// `full` | `partial-interop`。**禁止**出现 `full` 之外的"完整沙箱"表述。
    pub level: String,
    pub degraded: bool,
    #[serde(default)]
    pub degraded_reasons: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bwrap: Option<BwrapInfo>,
    pub net: NetMode,
}

/// 输入上限。`max_argv_total` 是**动态值**：`min(1 MiB, RLIMIT_STACK/4)`（D27）。
/// 读 `RLIMIT_STACK` 是 syscall，在 `execops` 里做；proto 只放纯函数（见 `limits::clamp_argv_total`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct LimitsInfo {
    pub max_argv_strlen: usize,
    pub max_argv_count: usize,
    pub max_argv_total: u64,
    pub max_env_count: usize,
    pub max_frame_bytes: usize,
    pub max_inline_bytes: usize,
    pub max_chunk_bytes: usize,
}

impl LimitsInfo {
    /// `max_argv_total` 由调用方算好后传入（execops 读 RLIMIT_STACK 后调用 `clamp_argv_total`）。
    pub fn with_argv_total(max_argv_total: u64) -> Self {
        Self {
            max_argv_strlen: MAX_ARGV_STRLEN,
            max_argv_count: MAX_ARGV_COUNT,
            max_argv_total,
            max_env_count: MAX_ENV_COUNT,
            max_frame_bytes: MAX_FRAME_BYTES,
            max_inline_bytes: MAX_INLINE_BYTES,
            max_chunk_bytes: MAX_CHUNK_BYTES,
        }
    }
}

/// 沙箱探针结果。`probe_ok=false` 时 `sandbox_dead=true`，`exec` 全拒（`fs` 仍可用）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct Assertions {
    pub probe_ok: bool,
    #[serde(default)]
    pub checked: Vec<AssertionResult>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct AssertionResult {
    /// `A1` … `A10`。
    pub name: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_use_dynamic_argv_total() {
        let l = LimitsInfo::with_argv_total(512 * 1024);
        assert_eq!(l.max_argv_total, 512 * 1024);
        assert_eq!(l.max_argv_strlen, MAX_ARGV_STRLEN);
        assert_eq!(l.max_argv_count, MAX_ARGV_COUNT);
    }

    #[test]
    fn hello_params_allow_missing_proto() {
        let p: HelloParams = serde_json::from_str("{}").expect("params");
        assert!(p.proto.is_none());
        assert!(p.client.is_none());
    }

    #[test]
    fn assertions_report_probe_state() {
        let a = Assertions {
            probe_ok: false,
            checked: vec![AssertionResult {
                name: "A10".into(),
                ok: false,
                detail: Some("host_owner=0 expected=1000".into()),
            }],
        };
        let s = serde_json::to_string(&a).expect("serialize");
        assert!(s.contains("\"probe_ok\":false"));
        assert!(s.contains("A10"));
    }
}
