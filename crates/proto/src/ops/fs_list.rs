//! `fs.list` 的参数与结果（04 §2.5）。
//!
//! 两条硬约束：
//! - **必须有上限**：`max_entries` 默认 1000、硬上限 10000，超限给 `truncated:true`。
//!   禁止无上限列表——那是"目录里有 30 万个文件"时把后端拖死的最短路径。
//! - **不跟随符号链接**：跟随便绕过了 allowlist 检查（04 §2.5）。条目里的
//!   `link_target` 给原始目标，`type` 给 `"symlink"`。

use serde::{Deserialize, Serialize};

/// 默认条目上限（04 §2.5）。
pub const DEFAULT_MAX_ENTRIES: usize = 1000;
/// 硬上限（04 §2.5）。
pub const HARD_MAX_ENTRIES: usize = 10_000;
/// T0 只支持 `max_depth = 1`。
pub const SUPPORTED_MAX_DEPTH: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct FsListParams {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default)]
    pub recursive: bool,
    #[serde(default)]
    pub max_depth: u32,
    #[serde(default = "default_max_entries")]
    pub max_entries: usize,
    #[serde(default)]
    pub include_hidden: bool,
    /// `false` 时不 stat，`size`/`mtime_ns`/`mode` 全部省略（省两次 syscall/条）。
    #[serde(default = "default_true")]
    pub include_stat: bool,
    #[serde(default = "default_order")]
    pub order: String,
}

fn default_max_entries() -> usize {
    DEFAULT_MAX_ENTRIES
}

fn default_true() -> bool {
    true
}

fn default_order() -> String {
    "name".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct FsListResult {
    pub entries: Vec<FsEntry>,
    /// 本次是否因上限而截断。
    pub truncated: bool,
    /// 实际扫描过的条目数（含被隐藏规则滤掉的）。
    pub scanned: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct FsEntry {
    pub name: String,
    /// `file` | `dir` | `symlink` | `other`
    #[serde(rename = "type")]
    pub entry_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mtime_ns: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<u32>,
    /// `type == "symlink"` 时给原始目标；**绝不跟随**。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link_target: Option<String>,
}

impl FsEntry {
    /// 从文件类型给 `type` 字符串。`symlink` 必须由调用方先判（`symlink_metadata`）。
    pub fn kind_of(meta: &std::fs::Metadata) -> &'static str {
        let ft = meta.file_type();
        if ft.is_symlink() {
            "symlink"
        } else if ft.is_dir() {
            "dir"
        } else if ft.is_file() {
            "file"
        } else {
            "other"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_has_a_default_cap() {
        let p: FsListParams = serde_json::from_str(r#"{"path":"/home/u"}"#).expect("params");
        assert_eq!(p.max_entries, DEFAULT_MAX_ENTRIES, "默认必须有上限");
        assert!(p.include_stat, "默认带 stat（调用方要 size 就得有）");
        assert_eq!(p.order, "name");
        assert_eq!(p.max_depth, 0);
    }

    #[test]
    fn entry_type_serializes_as_type() {
        let e = FsEntry {
            name: "a.rs".to_string(),
            entry_type: "file".to_string(),
            size: Some(12),
            mtime_ns: Some(1),
            mode: Some(420),
            link_target: None,
        };
        let v = serde_json::to_value(&e).expect("serialize");
        // 字段名必须是 `type`（04 §2.5），不能是 Rust 里的 `entry_type`
        assert_eq!(v["type"], "file");
        assert!(v.get("entry_type").is_none());
        assert!(v.get("link_target").is_none(), "非链接时不出现该字段");
    }

    #[test]
    fn stat_fields_are_optional() {
        let e = FsEntry {
            name: "d".to_string(),
            entry_type: "dir".to_string(),
            size: None,
            mtime_ns: None,
            mode: None,
            link_target: None,
        };
        let v = serde_json::to_value(&e).expect("serialize");
        assert!(v.get("size").is_none());
        assert!(v.get("mtime_ns").is_none());
    }
}
