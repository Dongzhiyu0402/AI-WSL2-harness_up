//! `bwrap.rs` 的断言（不 spawn 的部分：解析、realpath、错误分类）。

use std::path::Path;

use super::*;

#[test]
fn parses_plain_version() {
    assert_eq!(parse_version("bubblewrap 0.9.0"), Some((0, 9, 0)));
}

#[test]
fn parses_distro_suffixed_version() {
    // Debian/Ubuntu 打包常见 0.9.0-1ubuntu1；不许因为后缀就解析失败
    assert_eq!(parse_version("bubblewrap 0.9.0-1ubuntu1\n"), Some((0, 9, 0)));
}

#[test]
fn parses_two_part_and_v_prefixed_versions() {
    assert_eq!(parse_version("bubblewrap 0.8"), Some((0, 8, 0)));
    assert_eq!(parse_version("v0.11.1"), Some((0, 11, 1)));
}

#[test]
fn rejects_garbage() {
    assert_eq!(parse_version(""), None);
    assert_eq!(parse_version("bubblewrap\n"), None);
    assert_eq!(parse_version("no digits here"), None);
}

#[test]
fn min_version_matches_the_measured_environment() {
    // evidence/M0/env.json 实测 bubblewrap 0.9.0；D24 已定只验证 Ubuntu-24.04。
    // 这条断言的作用是：任何人想调低最低版本，都要先改这个测试并给出实测数据。
    assert_eq!(MIN_BWRAP_VERSION, (0, 9, 0));
}

#[test]
fn resolved_by_strings_are_exactly_the_three_contract_values() {
    // hello 会把这几个字符串原样报出去，测试按它们断言；不许自造第四个
    assert_eq!(ResolvedBy::Config.as_str(), "config");
    assert_eq!(ResolvedBy::DistroDefault.as_str(), "distro-default");
    assert_eq!(ResolvedBy::Path.as_str(), "path");
}

#[test]
fn realpath_is_applied_to_the_resolved_path() {
    // D28：钉死绝对路径，此后不查 PATH。/bin/sh 在 usr-merge 发行版上是符号链接。
    let resolved = resolve_bwrap(Some(Path::new("/bin/sh"))).expect("解析 /bin/sh");
    assert_eq!(resolved.resolved_by, ResolvedBy::Config);
    assert!(resolved.path.is_absolute(), "必须是 realpath 后的绝对路径");
    assert!(resolved.path.exists());
    assert!(!resolved.setuid, "/bin/sh 不该带 setuid 位");
}

#[test]
fn missing_config_path_is_not_silently_skipped() {
    // 04 §4.3 纪律：禁止兜底默认值。用户显式指定了 bwrap，就不能悄悄用另一个。
    let err = resolve_bwrap(Some(Path::new("/nonexistent/wslbridge-bwrap")))
        .expect_err("显式配置不存在必须报错，而不是回落到 PATH");
    assert_eq!(err.err, "BWRAP_MISSING");
    assert_eq!(err.reason, Some(Reason::NotFound));
}

#[test]
fn directory_is_not_a_valid_bwrap() {
    let err = resolve_bwrap(Some(Path::new("/usr"))).expect_err("/usr 是目录，不是可执行文件");
    assert_eq!(err.err, "BWRAP_MISSING");
    assert_eq!(err.reason, Some(Reason::NotExecutable));
}

#[test]
fn non_executable_file_is_reported_as_not_executable() {
    // 找一个存在但不可执行的文件：/etc/hostname 在 Ubuntu 上通常是 0644
    let p = Path::new("/etc/hostname");
    if !p.exists() {
        return; // 环境没有这个文件就跳过（不是 #[ignore]，是不做无效断言）
    }
    let meta = std::fs::metadata(p).expect("metadata");
    let mode = std::os::unix::fs::PermissionsExt::mode(&meta.permissions());
    if mode & 0o111 != 0 {
        return; // 该文件恰好可执行，这条用例不成立
    }
    let err = resolve_bwrap(Some(p)).expect_err("不可执行的文件必须被拒");
    assert_eq!(err.reason, Some(Reason::NotExecutable));
}
