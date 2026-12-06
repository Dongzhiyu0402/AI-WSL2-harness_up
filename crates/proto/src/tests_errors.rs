//! `errors.rs` 的断言。**逐字搬家，未改任何断言**——唯一改动是导入方式：
//! 原 `use super::*`（父模块 = `errors`）现在要写成 `use crate::errors::*`。
//!
//! 拆出来的原因只有一个：G03 要求单文件 ≤300 行，`errors.rs` 原本 392 行。

mod tests {
    use crate::errors::*;

    /// 04 §2.7 的表有 19 行（D16 写 18）。这里把差异钉在测试里，
    /// 让"少实现了一个码"这件事不可能悄悄发生。
    #[test]
    fn error_table_has_19_codes() {
        assert_eq!(ErrorCode::all().len(), 19);
    }

    #[test]
    fn codes_and_names_round_trip() {
        for c in ErrorCode::all() {
            assert_eq!(ErrorCode::from_err(c.err()), Some(*c), "{}", c.err());
            assert!(!c.err().is_empty());
            assert!(!c.default_message().is_empty());
        }
    }

    #[test]
    fn codes_are_unique() {
        let mut codes: Vec<i32> = ErrorCode::all().iter().map(|c| c.code()).collect();
        codes.sort_unstable();
        let before = codes.len();
        codes.dedup();
        assert_eq!(codes.len(), before, "整数码有重复");
    }

    #[test]
    fn jsonrpc_standard_codes_are_standard() {
        assert_eq!(ErrorCode::ParseError.code(), -32700);
        assert_eq!(ErrorCode::MethodNotFound.code(), -32601);
        assert_eq!(ErrorCode::InvalidParams.code(), -32602);
    }

    #[test]
    fn error_data_serializes_err_and_reason_as_strings() {
        let e = ErrorData::with_reason(ErrorCode::SandboxUnavailable, Reason::UidMappingMismatch);
        let v = serde_json::to_value(&e).expect("serialize");
        assert_eq!(v["err"], "SANDBOX_UNAVAILABLE");
        assert_eq!(v["reason"], "uid_mapping_mismatch");
        assert_eq!(v["retryable"], false);
        assert_eq!(e.code(), -32002);
    }
}
