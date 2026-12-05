//! JSON-RPC 2.0 信封（04 §1.4 / §2.1）。
//!
//! 只做三件事：把一行文本判成一个 [`Frame`]、拼响应字符串、判协议主版本。
//! 不碰 IO——读 stdin / 写 fd 是 `wslbridge` 二进制的事。

use serde_json::Value;

use crate::errors::{ErrorCode, ErrorData};

pub const JSONRPC_VERSION: &str = "2.0";

/// 一行输入被解析成的三种结果。未知字段一律忽略（04 §1.4 前向兼容）。
#[derive(Debug)]
pub enum Frame {
    /// 有 `id` 的请求，必须回一条响应。
    Call {
        id: Value,
        method: String,
        params: Value,
    },
    /// 无 `id` 的通知（客户端方向的 `$/cancelRequest` 走这里），不回响应。
    Notification { method: String, params: Value },
    /// 帧本身不合法。`id` 可能拿不到（JSON 都解析不出来），此时响应里 `id` 为 null。
    Invalid {
        id: Option<Value>,
        err: ErrorData,
    },
}

/// 解析一行 NDJSON。空行返回 `None`（不算错误，直接跳过）。
pub fn parse_line(line: &str) -> Option<Frame> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let value: Value = match serde_json::from_str(trimmed) {
        Ok(v) => v,
        Err(_) => {
            return Some(Frame::Invalid {
                id: None,
                err: ErrorData::new(ErrorCode::ParseError),
            })
        }
    };
    Some(classify_value(&value))
}

/// 已经是 `Value` 的帧走这里（bench 与单测复用）。
pub fn classify_value(value: &Value) -> Frame {
    let obj = match value.as_object() {
        Some(o) => o,
        None => {
            return Frame::Invalid {
                id: None,
                err: ErrorData::new(ErrorCode::InvalidRequest)
                    .message("frame must be a JSON object"),
            }
        }
    };

    let id = obj.get("id").cloned();

    if obj.get("jsonrpc").and_then(Value::as_str) != Some(JSONRPC_VERSION) {
        return Frame::Invalid {
            id,
            err: ErrorData::new(ErrorCode::InvalidRequest)
                .message("missing or wrong jsonrpc version")
                .field("jsonrpc"),
        };
    }

    let method = match obj.get("method").and_then(Value::as_str) {
        Some(m) => m.to_string(),
        None => {
            return Frame::Invalid {
                id,
                err: ErrorData::new(ErrorCode::InvalidRequest)
                    .message("missing method")
                    .field("method"),
            }
        }
    };

    let params = obj.get("params").cloned().unwrap_or(Value::Null);

    match id {
        Some(id) => Frame::Call { id, method, params },
        None => Frame::Notification { method, params },
    }
}

/// 成功响应。
pub fn result_response(id: &Value, result: Value) -> String {
    serde_json::json!({
        "jsonrpc": JSONRPC_VERSION,
        "id": id,
        "result": result,
    })
    .to_string()
}

/// 错误响应。`id` 缺失时写 `null`（JSON-RPC 允许 parse error 这样报）。
pub fn error_response(id: Option<&Value>, err: &ErrorData) -> String {
    serde_json::json!({
        "jsonrpc": JSONRPC_VERSION,
        "id": id.cloned().unwrap_or(Value::Null),
        "error": {
            "code": err.code(),
            "message": err.message,
            "data": err,
        },
    })
    .to_string()
}

/// 协议主版本是否兼容。`wslbridge/1` 的 major 是 `1`（04 §2.1）。
///
/// 主版本不符 → `PROTOCOL_VERSION_MISMATCH` 且**主动关连接**：协议不同版本的 op
/// 语义可能相反，硬跑比不跑更危险。
pub fn proto_major_is_compatible(proto: Option<&str>, expected: &str) -> bool {
    match proto {
        None => true, // 调用方没给就按当前版本处理
        Some(got) => match (major_of(got), major_of(expected)) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        },
    }
}

fn major_of(proto: &str) -> Option<&str> {
    proto.rsplit('/').next().map(str::trim)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_call() {
        let f = parse_line(r#"{"jsonrpc":"2.0","id":7,"method":"hello","params":{"proto":"wslbridge/1"}}"#)
            .expect("frame");
        match f {
            Frame::Call { id, method, params } => {
                assert_eq!(id, serde_json::json!(7));
                assert_eq!(method, "hello");
                assert_eq!(params["proto"], "wslbridge/1");
            }
            other => panic!("expected Call, got {other:?}"),
        }
    }

    #[test]
    fn parses_notification_without_id() {
        let f = parse_line(r#"{"jsonrpc":"2.0","method":"$/cancelRequest"}"#).expect("frame");
        assert!(matches!(f, Frame::Notification { .. }));
    }

    #[test]
    fn invalid_json_gives_parse_error_with_null_id() {
        let f = parse_line("{not json").expect("frame");
        match f {
            Frame::Invalid { id, err } => {
                assert!(id.is_none());
                assert_eq!(err.err, "PARSE_ERROR");
            }
            other => panic!("expected Invalid, got {other:?}"),
        }
    }

    #[test]
    fn missing_jsonrpc_is_invalid_request() {
        let f = parse_line(r#"{"id":1,"method":"hello"}"#).expect("frame");
        match f {
            Frame::Invalid { id, err } => {
                assert_eq!(id, Some(serde_json::json!(1)));
                assert_eq!(err.err, "INVALID_REQUEST");
            }
            other => panic!("expected Invalid, got {other:?}"),
        }
    }

    #[test]
    fn blank_line_is_skipped() {
        assert!(parse_line("   \n").is_none());
    }

    #[test]
    fn unknown_fields_are_ignored() {
        let f = parse_line(r#"{"jsonrpc":"2.0","id":"a","method":"exec","params":{},"x-future":1}"#)
            .expect("frame");
        assert!(matches!(f, Frame::Call { .. }));
    }

    #[test]
    fn proto_major_rules() {
        let expected = "wslbridge/1";
        assert!(proto_major_is_compatible(Some("wslbridge/1"), expected));
        assert!(proto_major_is_compatible(None, expected));
        assert!(!proto_major_is_compatible(Some("wslbridge/2"), expected));
        assert!(!proto_major_is_compatible(Some("garbage"), expected));
    }

    #[test]
    fn responses_are_single_line() {
        let r = result_response(&serde_json::json!(1), serde_json::json!({"a":"b\nc"}));
        assert!(!r.contains('\n'), "NDJSON 帧内不许有裸换行");
        let e = error_response(None, &ErrorData::new(ErrorCode::Internal));
        assert!(!e.contains('\n'));
    }
}
