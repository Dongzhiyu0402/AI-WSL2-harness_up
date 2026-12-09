//! `hello` 的装配（04 §2.1）。
//!
//! `hello` 是适配器做**本地分流决策**的唯一依据，所以三条都必须如实：
//! ① `bwrap.path` 是启动时 `realpath` 钉死后的绝对路径；② `resolved_by` 只用三个
//! 契约值（`config` / `distro-default` / `path`）；③ `limits.max_argv_total` 是
//! `RLIMIT_STACK` 算出来的**动态值**，不是写死的 1 MiB（D27）。
//!
//! 沙箱不可用时**返回错误**（`BWRAP_MISSING` / `SANDBOX_UNAVAILABLE`），不降级、
//! 不假成功——调用方据此停掉一切 exec（D08）。

use serde_json::Value;

use proto::envelope;
use proto::{
    BackendInfo, BwrapInfo, ErrorCode, ErrorData, HelloParams, HelloResult, SandboxInfo,
    PROTO_VERSION,
};

use crate::app::App;

pub fn handle(app: &App, params: &Value) -> Result<Value, Box<ErrorData>> {
    let parsed: HelloParams = serde_json::from_value(params.clone())
        .map_err(|e| invalid("params", format!("hello params: {e}")))?;

    // 主版本不符 → PROTOCOL_VERSION_MISMATCH，且 `rpc` 会因此关连接（04 §2.1）。
    if !envelope::proto_major_is_compatible(parsed.proto.as_deref(), PROTO_VERSION) {
        return Err(Box::new(
            ErrorData::new(ErrorCode::ProtocolVersionMismatch).message(format!(
                "client proto {:?} is incompatible with {PROTO_VERSION}",
                parsed.proto
            )),
        ));
    }

    // 启动期的判定结果原样复用：同一个 err/reason 在 hello 与 exec 上必须一致。
    let ready = app.readiness.as_ref().map_err(|e| e.clone())?;

    let result = HelloResult {
        proto: PROTO_VERSION.to_string(),
        // **能力清单从分发表算出来**，不手写第二份：手写必然与 `rpc::dispatch`
        // 漂移，而漂移的两个方向都危险——多登记一个 = 假成功，少登记一个 = 假不可用。
        // 只列业务 op（`hello`/`session.*` 属生命周期，04 §2.1）。
        capabilities: proto::Method::ALL
            .iter()
            .copied()
            .filter(|m| m.is_business_op() && m.implemented())
            .map(|m| m.as_str().to_string())
            .collect(),
        backend: BackendInfo {
            name: "wslbridge".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            build_profile: if cfg!(debug_assertions) {
                "debug".to_string()
            } else {
                "release".to_string()
            },
            git_sha: option_env!("WSLBRIDGE_GIT_SHA").map(str::to_string),
        },
        distro: app.distro.clone(),
        sandbox: SandboxInfo {
            level: ready.level.to_string(),
            // T0 不开 interop，所以永远不 degraded；开了才置 true 并给原因（04 §4.6.3）。
            degraded: false,
            degraded_reasons: Vec::new(),
            bwrap: Some(BwrapInfo {
                path: ready.bwrap.path.to_string_lossy().into_owned(),
                resolved_by: ready.bwrap.resolved_by_str().to_string(),
                version: Some(ready.bwrap.version.clone()),
                setuid: ready.bwrap.setuid,
            }),
            net: app.net,
        },
        limits: app.limits.clone(),
        assertions: ready.assertions.clone(),
    };

    serde_json::to_value(&result).map_err(|e| internal(format!("serialize hello: {e}")))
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
