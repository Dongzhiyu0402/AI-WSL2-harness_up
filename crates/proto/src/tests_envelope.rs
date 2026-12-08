//! `envelope.rs` 的断言。**逐字搬家，未改任何断言**——唯一改动是导入方式：
//! 原 `use super::*`（父模块 = `envelope`）现在要写成 `use crate::envelope::*`，
//! 并把 `MAX_JSON_DEPTH` / `Reason` / `Value` 的来源显式写出来。
//!
//! 拆出来的原因只有一个：G03 要求单文件 ≤300 行，`envelope.rs` 原本 318 行
//! （它自己已经是"逻辑 + 两套测试"三段，测试占了一半）。

mod tests {
    use crate::envelope::*;
    use crate::errors::{ErrorCode, ErrorData};

    #[test]
    fn parses_call() {
        let f = parse_line(
            r#"{"jsonrpc":"2.0","id":7,"method":"hello","params":{"proto":"wslbridge/1"}}"#,
        )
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
        let f =
            parse_line(r#"{"jsonrpc":"2.0","id":"a","method":"exec","params":{},"x-future":1}"#)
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

mod depth_tests {
    use crate::envelope::*;
    use crate::errors::Reason;
    use crate::limits::MAX_JSON_DEPTH;
    use serde_json::Value;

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
