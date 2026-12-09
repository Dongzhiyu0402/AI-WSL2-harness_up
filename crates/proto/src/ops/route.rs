//! `route.resolve` 的参数与结果（04 §2.6）。
//!
//! 这个 op 的职责只有一个：**回答「这个路径该在哪一边」，不读文件内容、不建目录**。
//! 所有适配器都必须用它，不许自己实现一套判定——否则六家 Harness 六套规则，
//! 文件会写到意想不到的地方（04 §2.6 原文）。
//!
//! `plane=win32` 是**正常结果**，不是错误：后端的职责就是告诉你"这个该回宿主处理"。

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct RouteResolveParams {
    pub path: String,
    /// 相对路径的基准。缺失 + 相对路径 → `reason:"relative_without_cwd"`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// `true` 时才真的 stat（默认 false：纯函数判定，不碰磁盘）。
    #[serde(default)]
    pub must_exist: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct RouteResolveResult {
    /// `distro` | `win32` | `denied`
    pub plane: String,
    /// `plane=distro` 时：本后端绑定的发行版名。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub distro: Option<String>,
    /// `plane=distro` 时：归一化后的发行版内绝对路径。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub distro_path: Option<String>,
    /// `plane=win32` 时：原样返回给宿主（大小写保留）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub win32_path: Option<String>,
    /// 是否做过词法归一化（`..` / `//` / `./` 折叠）。
    pub normalized: bool,
    /// 是否落在 allowlist 内。`plane=win32` 时为 `false`（不属于我们的平面）。
    pub inside_allowlist: bool,
    /// 命中的最长 allowlist 根（只给路径，不泄漏其它 policy 内容）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowlist_root: Option<String>,
    /// `must_exist:true` 时的探测结果；`false` 时为 `null`（**不探测**）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exists: Option<bool>,
    /// `plane=denied` 时的原因码（与 `error.data.reason` 同一套字符串）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn win32_is_not_an_error_shape() {
        // plane=win32 必须能作为**成功结果**表达：没有 error 字段，reason 为 null。
        let r = RouteResolveResult {
            plane: "win32".to_string(),
            distro: None,
            distro_path: None,
            win32_path: Some("C:\\proj\\a.rs".to_string()),
            normalized: false,
            inside_allowlist: false,
            allowlist_root: None,
            exists: None,
            reason: None,
        };
        let v = serde_json::to_value(&r).expect("serialize");
        assert_eq!(v["plane"], "win32");
        assert!(v.get("reason").is_none(), "win32 不带 reason");
        assert_eq!(v["win32_path"], "C:\\proj\\a.rs");
    }

    #[test]
    fn params_default_to_not_statting() {
        let p: RouteResolveParams = serde_json::from_str(r#"{"path":"/home/u/a"}"#).expect("params");
        assert!(!p.must_exist, "默认不 stat：判定是纯函数");
        assert!(p.cwd.is_none());
    }
}
