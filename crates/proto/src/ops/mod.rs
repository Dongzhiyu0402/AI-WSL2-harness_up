//! op 类型集合。M1-T0 只有 `hello` 与 `exec` 两个。
//!
//! 不为未实现的 op 预先建文件——空壳会诱使人在里面写错位置的代码（08 §3）。

pub mod exec;
pub mod hello;

/// 网络模式（04 §4.2）。只能在 `session.open` 定，不许 per-op 切换。
///
/// T0 只实现 `hello`/`exec`，还没有 `session.open`，所以默认取 `isolated`
/// 并在 `hello.sandbox` 里如实回报。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NetMode {
    /// 默认：`--unshare-net`
    Isolated,
    /// 显式放开：`--share-net`（安装依赖时才需要）
    Shared,
}

impl Default for NetMode {
    fn default() -> Self {
        NetMode::Isolated
    }
}

impl NetMode {
    pub fn as_str(self) -> &'static str {
        match self {
            NetMode::Isolated => "isolated",
            NetMode::Shared => "shared",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn net_mode_default_is_isolated() {
        assert_eq!(NetMode::default(), NetMode::Isolated);
        assert_eq!(NetMode::Isolated.as_str(), "isolated");
    }
}
