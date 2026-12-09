//! allowlist：`fs.*` 与 `sandbox` 挂载的**唯一事实来源**（04 §4.3）。
//!
//! 从 `path.rs` 拆出来只为满足 G03（单文件 ≤300 行）；内容边界是清晰的：
//! 这里只回答"这个路径属于哪个 root / 是否被 deny"，不做词法归一化、不做平面判定。
//!
//! 判定顺序写死：**deny > roots > 默认拒绝**。`deny` 内的路径即使落在某个 root
//! 之下也拒绝——覆盖"项目就在 home 里"这个最常见情形（04 §4.3）。

use std::path::{Path, PathBuf};

/// allowlist。`roots` 是唯一可信来源，`denies` 优先于 `roots`。
#[derive(Debug, Clone)]
pub struct AllowList {
    home: PathBuf,
    roots: Vec<PathBuf>,
    denies: Vec<PathBuf>,
}

impl AllowList {
    pub fn new(home: PathBuf, roots: Vec<PathBuf>, denies: Vec<PathBuf>) -> Self {
        Self {
            home,
            roots,
            denies,
        }
    }

    /// D12 案 A 的默认 policy：`roots=[$HOME]` + 首版 8 条 deny（一条不许少）。
    ///
    /// 这段注释不是免责声明：改这一行的人必须知道自己放宽了什么。
    /// `$HOME` 下**未列入 deny 的其他凭据仍可被读**（`~/.config/gcloud`、
    /// `~/.azure`、`~/.git-credentials` 等）——04 §4.3 要求这条代价对用户可见。
    pub fn default_from_home(home: &Path) -> Self {
        let denies = [
            ".ssh",
            ".gnupg",
            ".aws",
            ".config/gh",
            ".netrc",
            ".docker/config.json",
            ".kube",
            ".npmrc",
        ]
        .iter()
        .map(|rel| home.join(rel))
        .collect();
        Self {
            home: home.to_path_buf(),
            roots: vec![home.to_path_buf()],
            denies,
        }
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    pub fn denies(&self) -> &[PathBuf] {
        &self.denies
    }

    /// 最长前缀匹配（按路径分量）。
    pub fn longest_root_containing(&self, path: &Path) -> Option<PathBuf> {
        self.roots
            .iter()
            .filter(|root| starts_with_components(path, root))
            .max_by_key(|root| root.components().count())
            .cloned()
    }

    /// deny 命中（按路径分量，含祖先）。
    pub fn denied(&self, path: &Path) -> Option<PathBuf> {
        self.denies
            .iter()
            .find(|deny| starts_with_components(path, deny))
            .cloned()
    }
}

/// 逐段比较 `path` 是否以 `prefix` 开头。
///
/// 不用 `str::starts_with`：`/tmpfoo` 会被 `/tmp` 命中，`/home/user2` 会被
/// `/home/user` 命中——这两类误判在 allowlist 上就是越权或误拒。
pub fn starts_with_components(path: &Path, prefix: &Path) -> bool {
    let mut actual = path.components();
    for expected in prefix.components() {
        match actual.next() {
            Some(c) if c == expected => {}
            _ => return false,
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    // deny / 最长前缀 / 兄弟前缀误判这三类用例在 `tests_path.rs` 里**走完整 classify**
    // 测过了；这里只保留 AllowList 自身的纯逻辑，避免同一断言写两遍（E32）。

    #[test]
    fn longest_root_wins() {
        let allow = AllowList::new(
            PathBuf::from("/home/u"),
            vec![PathBuf::from("/home/u"), PathBuf::from("/home/u/proj")],
            Vec::new(),
        );
        assert_eq!(
            allow.longest_root_containing(Path::new("/home/u/proj/src/a.rs")),
            Some(PathBuf::from("/home/u/proj"))
        );
    }

    #[test]
    fn default_policy_has_the_eight_denies() {
        // 04 §4.3：首版 8 条 deny 写死，不允许首版缺失
        let allow = AllowList::default_from_home(Path::new("/home/u"));
        assert_eq!(allow.denies().len(), 8);
        assert_eq!(allow.roots().len(), 1);
        assert_eq!(allow.home(), Path::new("/home/u"));
    }

    #[test]
    fn starts_with_components_is_component_wise() {
        assert!(starts_with_components(
            Path::new("/a/b/c"),
            Path::new("/a/b")
        ));
        assert!(!starts_with_components(
            Path::new("/ab/c"),
            Path::new("/a")
        ));
        assert!(starts_with_components(Path::new("/a"), Path::new("/a")));
    }
}
