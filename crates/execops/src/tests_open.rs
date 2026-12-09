//! `open.rs` 的断言：**会碰真实文件系统**，但只在我们自己的状态目录里造夹具。
//!
//! 不用 `/tmp`（D35/WB29），也不碰用户的真实文件。

use std::path::PathBuf;

use proto::Reason;

use super::*;

/// 造一个只属于本测试的目录，返回 `(目录, allowlist)`。
fn fixture(tag: &str) -> (PathBuf, AllowList) {
    let base = crate::statepath::state_root().expect("状态目录");
    let dir = base.join(format!("test-open-{}-{tag}", std::process::id()));
    crate::statepath::ensure_dir(&dir).expect("建测试目录");
    let allow = AllowList::new(dir.clone(), vec![dir.clone()], Vec::new());
    (dir, allow)
}

#[test]
fn opens_a_regular_file_inside_the_allowlist() {
    use std::io::Read;

    let (dir, allow) = fixture("regular");
    let file = dir.join("a.txt");
    std::fs::write(&file, b"hello").expect("写夹具");

    let mut opened = open_ro(&allow, &file).expect("应当能打开");
    let mut buf = String::new();
    opened.file.read_to_string(&mut buf).expect("读");
    assert_eq!(buf, "hello");

    std::fs::remove_dir_all(&dir).expect("清理");
}

#[test]
fn symlink_pointing_inside_the_allowlist_is_still_rejected() {
    // R3 的核心：目标**在** allowlist 内也拒。理由不是"目标不安全"，而是
    // 一旦允许跟随，判断"目标到底在哪"就得再看一层，而那一层随时可变。
    let (dir, allow) = fixture("symlink-in");
    let target = dir.join("target.txt");
    std::fs::write(&target, b"x").expect("写目标");
    let link = dir.join("link.txt");
    std::os::unix::fs::symlink(&target, &link).expect("建符号链接");

    let err = open_ro(&allow, &link).expect_err("符号链接必须被拒");
    assert_eq!(err.err, "PATH_NOT_ALLOWED");
    assert_eq!(err.reason, Some(Reason::SymlinkEscape));

    std::fs::remove_dir_all(&dir).expect("清理");
}

#[test]
fn symlink_to_outside_is_also_rejected() {
    let (dir, allow) = fixture("symlink-out");
    let link = dir.join("etc-link");
    std::os::unix::fs::symlink("/etc", &link).expect("建符号链接");

    let err = open_ro(&allow, &link).expect_err("指向外部的链接必须被拒");
    assert_eq!(err.reason, Some(Reason::SymlinkEscape));

    std::fs::remove_dir_all(&dir).expect("清理");
}

#[test]
fn symlinked_ancestor_is_rejected() {
    // 只查最后一段是不够的：父目录是符号链接同样能穿出去
    let (dir, allow) = fixture("symlink-ancestor");
    let real_sub = dir.join("realsub");
    crate::statepath::ensure_dir(&real_sub).expect("建子目录");
    std::fs::write(real_sub.join("f.txt"), b"x").expect("写文件");
    let link_dir = dir.join("linkdir");
    std::os::unix::fs::symlink(&real_sub, &link_dir).expect("建目录链接");

    let err = open_ro(&allow, &link_dir.join("f.txt")).expect_err("祖先符号链接必须被拒");
    assert_eq!(err.reason, Some(Reason::SymlinkEscape));

    std::fs::remove_dir_all(&dir).expect("清理");
}

#[test]
fn directory_is_not_a_regular_file() {
    let (dir, allow) = fixture("dir");
    let err = open_ro(&allow, &dir).expect_err("目录不能当文件读");
    assert_eq!(err.err, "IO_ERROR");
    assert_eq!(err.reason, Some(Reason::NotRegular));

    std::fs::remove_dir_all(&dir).expect("清理");
}

#[test]
fn outside_allowlist_is_rejected_before_opening() {
    let (_dir, allow) = fixture("outside");
    let err = open_ro(&allow, Path::new("/etc/passwd")).expect_err("越界必须被拒");
    assert_eq!(err.err, "PATH_NOT_ALLOWED");
    assert_eq!(err.reason, Some(Reason::OutsideAllowlist));
}

#[test]
fn denied_path_is_rejected_with_policy_deny() {
    let (dir, _) = fixture("deny");
    let deny = dir.join(".ssh");
    crate::statepath::ensure_dir(&deny).expect("建 deny 目录");
    let allow = AllowList::new(dir.clone(), vec![dir.clone()], vec![deny.clone()]);

    let err = open_ro(&allow, &deny.join("id_rsa")).expect_err("deny 必须拒绝");
    assert_eq!(err.reason, Some(Reason::PolicyDeny));

    std::fs::remove_dir_all(&dir).expect("清理");
}

#[test]
fn missing_file_reports_io_error_without_lying_about_reason() {
    let (dir, allow) = fixture("missing");
    let err = open_ro(&allow, &dir.join("nope.txt")).expect_err("不存在");
    assert_eq!(err.err, "IO_ERROR");
    // 不存在 ≠ 非普通文件；不许借 not_regular 的名义报
    assert_ne!(err.reason, Some(Reason::NotRegular));

    std::fs::remove_dir_all(&dir).expect("清理");
}

#[test]
fn is_inside_uses_component_comparison() {
    let allow = AllowList::default_from_home(Path::new("/home/user"));
    assert!(is_inside(&allow, Path::new("/home/user/a")));
    assert!(!is_inside(&allow, Path::new("/home/user2/a")));
}
