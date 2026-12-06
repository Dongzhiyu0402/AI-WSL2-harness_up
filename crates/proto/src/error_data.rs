//! `error.data` 的规范形状（04 §2.7 / §2.7.2 裁定 3）。
//!
//! 从 `errors.rs` 拆出来的唯一原因：G03 单文件 ≤300 行。**内容逐字搬家**。
//!
//! 04 §2.7.2 的规则：`error.data` 是**唯一**规范形状，调用方只在这里分支。
//! `error.code`（int）是 JSON-RPC 2.0 §5.1 强制要求的传输层字段，
//! 只给不支持 `data` 的通用客户端做粗分类；适配器与测试**不许**读它。

use crate::errors::ErrorCode;
use crate::reason::Reason;

/// `data.detail`。允许为空的字段一律 `Option` 且不序列化。
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct ErrorDetail {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failed_assert: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub errno: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deny_rule: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_owner: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inside_uid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected: Option<String>,
}

/// `error.data` — 唯一规范形状（04 §2.7.2 裁定 3）。
#[derive(Debug, Clone, serde::Serialize)]
pub struct ErrorData {
    pub err: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<Reason>,
    pub message: String,
    pub detail: ErrorDetail,
    pub retryable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub op: Option<String>,
}

impl ErrorData {
    pub fn new(code: ErrorCode) -> Self {
        ErrorData {
            err: code.err().to_string(),
            reason: None,
            message: code.default_message().to_string(),
            detail: ErrorDetail::default(),
            retryable: code.retryable(),
            op: None,
        }
    }

    pub fn with_reason(code: ErrorCode, reason: Reason) -> Self {
        let mut e = ErrorData::new(code);
        e.reason = Some(reason);
        e
    }

    pub fn reason(mut self, reason: Reason) -> Self {
        self.reason = Some(reason);
        self
    }

    pub fn message(mut self, msg: impl Into<String>) -> Self {
        self.message = msg.into();
        self
    }

    pub fn op(mut self, op: &str) -> Self {
        self.op = Some(op.to_string());
        self
    }

    pub fn field(mut self, field: &str) -> Self {
        self.detail.field = Some(field.to_string());
        self
    }

    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.detail.hint = Some(hint.into());
        self
    }

    pub fn code(&self) -> i32 {
        ErrorCode::from_err(&self.err)
            .map(|c| c.code())
            .unwrap_or(ErrorCode::Internal.code())
    }
}
