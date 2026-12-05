//! JSON-RPC 2.0 信封（04 §1.4 / §2.1）。
//!
//! 只做三件事：把一行文本判成一个 [`Frame`]、拼响应字符串、判协议主版本。
//! 不碰 IO——读 stdin / 写 fd 是 `wslbridge` 二进制的事。

use serde_json::Value;

use crate::errors::{ErrorCode, ErrorData, Reason};
use crate::limits::MAX_JSON_DEPTH;

pub const JSONRPC_VERSION: &str = "2.0";

/// 计算 JSON 嵌套深度（04 §1.4.1）。
///
/// 定义：最外层 `{` / `[` 计 1，每进出各 ±1，**标量不加深度**（顶层标量深度 0）。
///
/// **必须用显式栈迭代，不能递归**（递归在深输入下自己就爆栈了），
/// 也**不能手写预扫描器数括号** —— 那等于重写一个必须正确处理 `\"`、`\\`、代理对的
/// 词法分析器，一旦有 bug，构造过的字符串就能静默绕过深度检查。
/// 栈安全由 serde_json 的 128 兜底保证（**不许** `disable_recursion_limit()`）。
pub fn json_depth(value: &Value) -> usize {
    let mut max = 0usize;
    let mut stack: Vec<(&Value, usize)> = vec![(value, 0)];
    while let Some((v, d)) = stack.pop() {
        match v {
            Value::Array(items) => {
                let nd = d + 1;
                if nd > max {
                    max = nd;
                }
                for item in items {
                    stack.push((item, nd));
                }
            }
            Value::Object(map) => {
                let nd = d + 1;
                if nd > max {
                    max = nd;
                }
                for (_, item) in map {
                    stack.push((item, nd));
                }
            }
            // 标量不加深度
            _ => {}
        }
    }
    max
}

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
    // 深度检查放在最前面：超限时连 id 都可能不可信，但能拿到就带上，便于调用方对账。
    if json_depth(value) > MAX_JSON_DEPTH {
        return Frame::Invalid {
            id: value.get("id").cloned(),
            err: ErrorData::new(ErrorCode::PayloadTooLarge)
                .reason(Reason::Depth)
                .message(format!(
                    "JSON nesting depth exceeds {MAX_JSON_DEPTH} (修法：改适配器的 schema，正常 op 深度 <= 10)"
                )),
        };
    }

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

#[cfg(test)]
mod depth_tests {
    use super::*;

    /// 造一个总容器深度恰为 `container_depth` 的合法帧：
    /// 外层帧对象占 1 层，`params` 里再嵌 `container_depth - 1` 层数组。
    fn nested_frame(container_depth: usize) -> String {
        let inner = container_depth - 1;
        let open = "[".repeat(inner);
        let close = "]".repeat(inner);
        format!(r#"{{"jsonrpc":"2.0","id":1,"method":"hello","params":{open}1{close}}}"#)
    }

    #[test]
    fn depth_64_must_succeed() {
        // 「等于上限必须成功」—— 与 §2.2 的 argv 上限是同一条纪律
        let s = nested_frame(MAX_JSON_DEPTH);
        let v: Value = serde_json::from_str(&s).expect("parse");
        assert_eq!(json_depth(&v), MAX_JSON_DEPTH);
        assert!(matches!(classify_value(&v), Frame::Call { .. }));
    }

    #[test]
    fn depth_65_must_be_rejected() {
        let s = nested_frame(MAX_JSON_DEPTH + 1);
        let v: Value = serde_json::from_str(&s).expect("parse");
        assert_eq!(json_depth(&v), MAX_JSON_DEPTH + 1);
        match classify_value(&v) {
            Frame::Invalid { id, err } => {
                assert_eq!(err.err, "PAYLOAD_TOO_LARGE");
                // 必须是 depth 而不是 frame：前者改 schema，后者要分片，修法不同
                assert_eq!(err.reason, Some(Reason::Depth));
                assert_eq!(id, Some(serde_json::json!(1)), "超限时也要带上 id 便于对账");
            }
            other => panic!("expected Invalid, got {other:?}"),
        }
    }

    #[test]
    fn scalar_does_not_add_depth() {
        assert_eq!(json_depth(&serde_json::json!(1)), 0);
        assert_eq!(json_depth(&serde_json::json!("x")), 0);
        assert_eq!(json_depth(&serde_json::json!({})), 1);
        assert_eq!(json_depth(&serde_json::json!([1, 2])), 1);
        assert_eq!(json_depth(&serde_json::json!({"a": {"b": 1}})), 2);
    }

    #[test]
    fn parse_line_also_enforces_depth() {
        let s = nested_frame(MAX_JSON_DEPTH + 1);
        match parse_line(&s).expect("frame") {
            Frame::Invalid { err, .. } => assert_eq!(err.reason, Some(Reason::Depth)),
            other => panic!("expected Invalid, got {other:?}"),
        }
    }
}
