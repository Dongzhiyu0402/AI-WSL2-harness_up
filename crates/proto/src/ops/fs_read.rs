//! `fs.read` 的参数与结果（04 §2.3）。
//!
//! 字段名按 **04 §2.3** 落（`data` + `encoding`），不另起 `text` / `bytes_b64`：
//! 同一个载荷给两个名字，等于制造两个真相，而且 8 MiB 级的内联会被复制两份。
//! 编码语义：`auto` 先试 UTF-8，非法字节 → 整个载荷 base64 并把 `encoding` 置
//! `"base64"`。**绝不静默替换为 U+FFFD**（那会悄悄损坏二进制）。

use serde::{Deserialize, Serialize};

/// 单次读取的默认长度（04 §2.3：默认 8 MiB，上限同样 8 MiB）。
pub const DEFAULT_READ_LENGTH: u64 = 8 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct FsReadParams {
    pub path: String,
    /// 相对路径基准。T0 无 session，`cwd` 由调用方显式给。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default)]
    pub offset: u64,
    #[serde(default = "default_length")]
    pub length: u64,
    /// `auto` | `utf8` | `base64`
    #[serde(default = "default_encoding")]
    pub encoding: String,
    /// ETag 命中则返回 `unchanged:true` 且不下发 `data`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub if_none_match: Option<String>,
}

fn default_length() -> u64 {
    DEFAULT_READ_LENGTH
}

fn default_encoding() -> String {
    "auto".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct FsReadResult {
    /// 本次读到的内容（`encoding` 决定它是原文还是 base64）。
    /// `unchanged:true` 时不出现。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<String>,
    /// `utf8` | `base64`
    pub encoding: String,
    /// 本次实际返回的原始字节数（**不是** base64 后的长度）。
    pub bytes: u64,
    /// 文件的**全量**大小。切片读取时它不变，调用方据此算进度。
    pub size: u64,
    /// 本片是否已到文件末尾。
    pub eof: bool,
    /// `<size>:<mtime_ns>:<inode>`
    pub etag: String,
    pub mode: u32,
    pub mtime_ns: i64,
    /// ETag 命中时为 `true`，此时没有 `data`。
    pub unchanged: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_the_contract() {
        let p: FsReadParams = serde_json::from_str(r#"{"path":"/home/u/a.rs"}"#).expect("params");
        assert_eq!(p.offset, 0);
        assert_eq!(p.length, DEFAULT_READ_LENGTH);
        assert_eq!(p.encoding, "auto");
        assert!(p.if_none_match.is_none());
    }

    #[test]
    fn size_is_the_whole_file_not_the_slice() {
        // 这条是给实现方的提醒：切片读取时 `bytes != size` 才是正常状态
        let r = FsReadResult {
            data: Some("abcd".to_string()),
            encoding: "utf8".to_string(),
            bytes: 4,
            size: 1_000_000,
            eof: false,
            etag: "1000000:1:42".to_string(),
            mode: 420,
            mtime_ns: 1,
            unchanged: false,
        };
        let v = serde_json::to_value(&r).expect("serialize");
        assert_eq!(v["bytes"], 4);
        assert_eq!(v["size"], 1_000_000);
        assert_eq!(v["eof"], false);
    }

    #[test]
    fn unchanged_omits_data() {
        let r = FsReadResult {
            data: None,
            encoding: "utf8".to_string(),
            bytes: 0,
            size: 12,
            eof: true,
            etag: "12:1:42".to_string(),
            mode: 420,
            mtime_ns: 1,
            unchanged: true,
        };
        let v = serde_json::to_value(&r).expect("serialize");
        assert!(v.get("data").is_none(), "unchanged 时不下发 data");
        assert_eq!(v["unchanged"], true);
    }
}
