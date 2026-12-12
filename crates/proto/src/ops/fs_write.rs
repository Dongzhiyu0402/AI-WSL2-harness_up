//! `fs.write`（04 §2.4）。
//!
//! **M1-T1 只实现 `atomic` 模式**：`stream` 模式（>8 MiB 分片）在契约里存在，
//! 但实现层按 `UNSUPPORTED` 明确拒绝，不静默降级成"一次塞完"——
//! 那会在 8 MiB 以上悄悄改变内存与失败行为。
//!
//! 两种模式在契约里都**必须**走 `<target>.wslbridge-tmp-<id>` + `rename()`：
//! 崩溃时目标文件不许半写。这条不是性能优化，是"断电后文件还在"的唯一保证。

use serde::{Deserialize, Serialize};

/// 写入模式。默认 `atomic`（04 §2.4）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WriteMode {
    /// 单帧写完 + `rename()` 原子替换。≤ 8 MiB。
    #[default]
    Atomic,
    /// 分片流式写入。M1-T1 **未实现**，调用会得到 `UNSUPPORTED`。
    Stream,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct FsWriteParams {
    pub path: String,
    /// 相对路径基准。T0 无 session，`cwd` 由调用方显式给。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,

    #[serde(default)]
    pub write_mode: WriteMode,

    /// 要写入的内容；`encoding` 决定它是原文还是 base64。
    /// `atomic` 模式必填（`stream` 模式用 `phase` 分片，本段未实现）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<String>,

    /// `utf8` | `base64`（默认 `utf8`）。**不接受 `auto`**：写入没有"猜"的余地，
    /// 猜错就是把二进制当文本写坏。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encoding: Option<String>,

    /// 父目录不存在时是否创建。默认 `false`（04 §2.4：自动建目录 = 意外的目录结构污染）。
    #[serde(default)]
    pub create_parents: bool,

    /// 目标权限位（八进制）。缺省 0o644。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<u32>,

    /// 乐观并发控制：非 null 时，实际 etag 不匹配 → `IO_ERROR` + `reason:"etag_mismatch"`。
    /// 目标文件不存在也算不匹配（调用方以为有旧版本）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect_etag: Option<String>,

    /// `stream` 模式用。本段只用于**识别并拒绝**，不参与 `atomic` 逻辑。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct FsWriteResult {
    /// 最终落盘的绝对路径（临时文件名不外泄）。
    pub path: String,
    /// 写入的原始字节数。
    pub bytes: u64,
    /// 写完后重新 stat 得到的 etag：`<size>:<mtime_ns>:<inode>`。
    /// **不是**请求里的 `expect_etag`（那是校验用，不是结果）。
    pub etag: String,
    /// 目标此前不存在则为 `true`。
    pub created: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_write_mode_is_atomic() {
        assert_eq!(WriteMode::default(), WriteMode::Atomic);
        assert_eq!(
            serde_json::to_string(&WriteMode::Atomic).expect("ser"),
            "\"atomic\""
        );
    }

    #[test]
    fn params_accept_minimal_atomic_write() {
        let p: FsWriteParams = serde_json::from_str(r#"{"path":"/home/u/a.txt","data":"hi"}"#)
            .expect("params");
        assert_eq!(p.write_mode, WriteMode::Atomic);
        assert_eq!(p.encoding.as_deref(), None, "缺省应留给实现当 utf8");
        assert!(!p.create_parents);
        assert!(p.expect_etag.is_none());
    }

    #[test]
    fn stream_mode_is_representable_not_silently_atomic() {
        // 之所以要能反序列化出 Stream，是为了让实现层**明确拒绝**；
        // 若这里解析失败，调用方会收到一个含糊的 INVALID_PARAMS，掩盖真正原因。
        let p: FsWriteParams = serde_json::from_str(
            r#"{"path":"/home/u/big.bin","write_mode":"stream","phase":"begin"}"#,
        )
        .expect("params");
        assert_eq!(p.write_mode, WriteMode::Stream);
        assert_eq!(p.phase.as_deref(), Some("begin"));
    }

    #[test]
    fn result_carries_created_flag() {
        let r = FsWriteResult {
            path: "/home/u/a.txt".into(),
            bytes: 2,
            etag: "2:123:456".into(),
            created: true,
        };
        let s = serde_json::to_string(&r).expect("ser");
        assert!(s.contains("\"created\":true"));
    }
}
