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
    assert_eq!(
        parse_version("bubblewrap 0.9.0-1ubuntu1\n"),
        Some((0, 9, 0))
    );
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
    use std::os::unix::fs::PermissionsExt;

    // **自己造文件，不用宿主现成的**：原来依赖 /etc/hostname 恰好是 0644，
    // 那等于把断言建在环境上 —— 换台机器（或某发行版把它设成 0755）这条就静默不测了。
    // 现在 mode 由我们决定，且"不可执行"这个前提本身也被断言掉。
    let root = crate::statepath::state_root().expect("状态目录（测试用它当临时区，不碰 /tmp）");
    let dir = root.join(format!("test-noexec-{}", std::process::id()));
    crate::statepath::ensure_dir(&dir).expect("建测试目录");
    let file = dir.join("bwrap");
    std::fs::write(&file, b"#!/bin/sh\nexit 1\n").expect("写测试文件");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).expect("chmod 0644");

    let mode = std::fs::metadata(&file)
        .expect("metadata")
        .permissions()
        .mode();
    assert_eq!(mode & 0o111, 0, "测试前提：我们建的文件必须不可执行");

    let err = resolve_bwrap(Some(file.as_path())).expect_err("不可执行的文件必须被拒");
    assert_eq!(err.err, "BWRAP_MISSING");
    assert_eq!(err.reason, Some(Reason::NotExecutable));

    // 清理：一个测试在用户的状态目录里留垃圾，下次他会先来查这个
    std::fs::remove_file(&file).expect("删测试文件");
    std::fs::remove_dir(&dir).expect("删测试目录");
}
