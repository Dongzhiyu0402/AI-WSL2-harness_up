//! `path.rs` 的断言：判定表 13 条里可离线判定的部分 + §5.4 的反例 R1–R3。

use std::path::{Path, PathBuf};

use proto::Reason;

use super::*;

fn allow() -> AllowList {
    AllowList::default_from_home(Path::new("/home/u"))
}

fn classify_from(p: &str, cwd: Option<&str>) -> ErrorResult<Route> {
    classify(p, cwd, "Ubuntu-24.04", &allow())
}

// ---------- 判定表 ----------

#[test]
fn absolute_path_inside_home_is_distro() {
    let r = classify_from("/home/u/proj/a.rs", None).expect("distro");
    assert_eq!(r.plane, Plane::Distro);
    assert_eq!(r.distro_path, Some(PathBuf::from("/home/u/proj/a.rs")));
    assert_eq!(r.allowlist_root, Some(PathBuf::from("/home/u")));
    assert!(r.normalized);
}

#[test]
fn drive_letter_is_win32_not_an_error() {
    // #6：win32 是**正常结果**，交回宿主处理
    for p in ["C:\\proj\\a.rs", "D:/x", "z:\\"] {
        let r = classify_from(p, None).expect("win32 不该报错");
        assert_eq!(r.plane, Plane::Win32, "{p}");
        assert!(r.distro_path.is_none());
    }
}

#[test]
fn mnt_drive_is_win32() {
    // 内容在 NTFS 上；判成 distro 会把 Windows 文件当发行版文件处理（见 path.rs 的偏差说明）
    let r = classify_from("/mnt/c/proj/a.rs", None).expect("win32");
    assert_eq!(r.plane, Plane::Win32);
}

#[test]
fn mnt_wslg_is_not_a_drive() {
    // /mnt/wslg 不是 Windows 盘 → 走 distro 判定 → 不在 allowlist → 拒绝
    let err = classify_from("/mnt/wslg/x", None).expect_err("not a drive letter");
    assert_eq!(err.err, "PATH_NOT_ALLOWED");
    assert_eq!(err.reason, Some(Reason::OutsideAllowlist));
}

#[test]
fn unc_wsl_host_with_bound_distro_is_distro() {
    let r = classify_from(r"\\wsl.localhost\Ubuntu-24.04\home\u\a.rs", None).expect("distro");
    assert_eq!(r.plane, Plane::Distro);
    assert_eq!(r.distro_path, Some(PathBuf::from("/home/u/a.rs")));
}

#[test]
fn unc_wsl_dollar_form_also_works() {
    let r = classify_from(r"\\wsl$\Ubuntu-24.04\home\u", None).expect("distro");
    assert_eq!(r.plane, Plane::Distro);
}

#[test]
fn unc_other_distro_is_denied_with_reason() {
    // #3：别的发行版 → other_distro
    let err = classify_from(r"\\wsl.localhost\Debian\home", None).expect_err("other distro");
    assert_eq!(err.err, "PATH_NOT_ALLOWED");
    assert_eq!(err.reason, Some(Reason::OtherDistro));
}

#[test]
fn unc_non_wsl_host_is_unsupported() {
    // #7：\\nas\share → unc_unsupported
    let err = classify_from(r"\\nas\share\x", None).expect_err("unc");
    assert_eq!(err.reason, Some(Reason::UncUnsupported));
}

#[test]
fn extended_prefixes_are_stripped() {
    // #4 / #5（大写形态，保留这条是为了证明"大写仍过"——只测小写会让人以为只支持小写）
    let a = classify_from(r"\\?\UNC\wsl.localhost\Ubuntu-24.04\home\u\a", None).expect("strip unc");
    assert_eq!(a.plane, Plane::Distro);
    assert_eq!(a.distro_path, Some(PathBuf::from("/home/u/a")));
    let b = classify_from(r"\\?\C:\proj", None).expect("strip drive");
    assert_eq!(b.plane, Plane::Win32);
}

#[test]
fn extended_unc_prefix_is_case_insensitive() {
    // Windows 的 `\\?\` 与 `UNC\` 都大小写无关。大小写敏感的实现会把它剥成
    // `unc\wsl.localhost\…`，然后掉进相对路径分支报 relative_without_cwd ——
    // 一个看起来合理、实际完全指错方向的错误。
    let r = classify_from(r"\\?\unc\wsl.localhost\Ubuntu-24.04\home\u\a", None)
        .expect("小写扩展 UNC 必须认");
    assert_eq!(r.plane, Plane::Distro);
    assert_eq!(r.distro_path, Some(PathBuf::from("/home/u/a")));

    // 盘符形态同样大小写无关（`\\?\c:\x`）
    let d = classify_from(r"\\?\c:\proj", None).expect("小写盘符");
    assert_eq!(d.plane, Plane::Win32);
}

#[test]
fn tilde_expands_to_home() {
    // #9
    let r = classify_from("~/proj/a.rs", None).expect("tilde");
    assert_eq!(r.distro_path, Some(PathBuf::from("/home/u/proj/a.rs")));
}

#[test]
fn prefix_shorter_than_expected_does_not_panic() {
    // 这条锁住的**不是当前行为，是将来某次"优化"**：把 `raw.get(..len)` 改成
    // `&raw[..len]` 在 review 里看起来更直接，但它在短输入上是 panic。
    // 而路径来自调用方——能被打崩的判定函数等于一个远程 DoS。
    for raw in [r"\\", r"\\?\", r"\\?\UN", r"\\?\UNC"] {
        let result = classify_from(raw, None);
        assert!(result.is_err(), "{raw:?} 不该被当成合法 distro 路径");
    }
}

#[test]
fn bare_extended_prefix_falls_back_to_cwd() {
    // `\\?\` 剥完是空串 → 走 #11「空串视为 cwd」。这是 #5 与 #11 的**交叉点**，
    // 交叉点正是最容易没人测的地方。
    let r = classify_from(r"\\?\", Some("/home/u/proj")).expect("空串必须回落到 cwd");
    assert_eq!(r.plane, Plane::Distro);
    assert_eq!(r.distro_path, Some(PathBuf::from("/home/u/proj")));

    // cwd 也缺时两条规则叠加 → 必须是 BAD_PATH/empty，不许"猜一个路径"
    let e = classify_from(r"\\?\", None).expect_err("无 cwd 就该拒绝");
    assert_eq!(e.err, "BAD_PATH");
    assert_eq!(e.reason, Some(Reason::Empty));
}

#[test]
fn relative_without_cwd_is_denied() {
    // #10
    let err = classify_from("src/b.rs", None).expect_err("relative");
    assert_eq!(err.reason, Some(Reason::RelativeWithoutCwd));
}

#[test]
fn relative_with_cwd_joins_then_normalizes() {
    let r = classify_from("proj/./a.rs", Some("/home/u")).expect("joins");
    assert_eq!(r.distro_path, Some(PathBuf::from("/home/u/proj/a.rs")));
}

#[test]
fn empty_path_uses_cwd() {
    // #11
    let r = classify_from("", Some("/home/u/proj")).expect("cwd");
    assert_eq!(r.distro_path, Some(PathBuf::from("/home/u/proj")));
    assert_eq!(classify_from("", None).unwrap_err().reason, Some(Reason::Empty));
}

#[test]
fn nul_byte_is_bad_path() {
    // #12
    let err = classify_from("/home/u/a\0b", None).expect_err("nul");
    assert_eq!(err.err, "BAD_PATH");
    assert_eq!(err.reason, Some(Reason::NulByte));
}

// ---------- §5.4 反例 ----------

#[test]
fn r1_dotdot_to_etc_is_outside_allowlist() {
    // R1：/home/u/proj + ../../etc/passwd
    let err = classify_from("../../etc/passwd", Some("/home/u/proj")).expect_err("R1");
    assert_eq!(err.err, "PATH_NOT_ALLOWED");
    assert_eq!(err.reason, Some(Reason::OutsideAllowlist));
}

#[test]
fn r2_mixed_dotdot_is_outside_allowlist() {
    // R2：proj/../../etc/shadow
    let err = classify_from("proj/../../etc/shadow", Some("/home/u")).expect_err("R2");
    assert_eq!(err.reason, Some(Reason::OutsideAllowlist));
}

#[test]
fn r4_unc_dotdot_escape_is_outside_allowlist() {
    // R4：\\wsl.localhost\<distro>\..\..\Windows\System32\cmd.exe
    let err = classify_from(
        r"\\wsl.localhost\Ubuntu-24.04\..\..\Windows\System32\cmd.exe",
        None,
    )
    .expect_err("R4");
    assert_eq!(err.reason, Some(Reason::OutsideAllowlist));
}

#[test]
fn dotdot_above_root_is_rejected_not_clamped() {
    // 越过根再夹回来必须拒绝，否则 /home/u + ../../../etc/passwd 会被"折"回根内
    let err = classify_from("/../../etc/passwd", None).expect_err("above root");
    assert_eq!(err.reason, Some(Reason::OutsideAllowlist));
}

// ---------- deny 与 allowlist ----------

#[test]
fn deny_wins_over_roots() {
    // B2：deny 命中必须明确报错，不许当作文件不存在
    let err = classify_from("/home/u/.ssh/id_rsa", None).expect_err("deny");
    assert_eq!(err.err, "PATH_NOT_ALLOWED");
    assert_eq!(err.reason, Some(Reason::PolicyDeny));
}

#[test]
fn deny_covers_ancestors_by_component() {
    // .config/gh 下的任何东西都拒绝（不是只有目录本身）
    let err = classify_from("/home/u/.config/gh/hosts.yml", None).expect_err("deny ancestor");
    assert_eq!(err.reason, Some(Reason::PolicyDeny));
}

#[test]
fn outside_allowlist_is_not_silently_treated_as_missing() {
    // 04 §4.3 B2 的另一半：越界≠不存在，必须报 PATH_NOT_ALLOWED
    let err = classify_from("/etc/passwd", None).expect_err("outside");
    assert_eq!(err.reason, Some(Reason::OutsideAllowlist));
}

#[test]
fn sibling_prefix_is_not_confused_with_root() {
    // /home/user2 不许被 /home/user 命中（组件级比较）
    let allow_u = AllowList::default_from_home(Path::new("/home/user"));
    assert!(allow_u.longest_root_containing(Path::new("/home/user2/a")).is_none());
    assert!(allow_u.longest_root_containing(Path::new("/home/user/a")).is_some());
}

// ---------- 词法归一化 ----------

#[test]
fn lex_folds_slashes_and_dots() {
    assert_eq!(lex_normalize("/a//b/./c").expect("lex"), "/a/b/c");
}

#[test]
fn lex_keeps_trailing_slash() {
    // 04 §5.2 第 4 步：保留尾部 '/'（目录语义）
    assert_eq!(lex_normalize("/a/b/").expect("lex"), "/a/b/");
    assert_eq!(lex_normalize("/").expect("lex"), "/");
}

#[test]
fn lex_pops_on_dotdot() {
    assert_eq!(lex_normalize("/a/b/../c").expect("lex"), "/a/c");
}

#[test]
fn lex_rejects_dotdot_above_root() {
    assert_eq!(lex_normalize("/..").unwrap_err(), Reason::OutsideAllowlist);
    assert_eq!(lex_normalize("/a/../../b").unwrap_err(), Reason::OutsideAllowlist);
}

#[test]
fn lex_does_not_touch_case_or_unicode() {
    // 折叠大小写或做 NFC/NFD 会改字节、破坏路径
    assert_eq!(lex_normalize("/A/B").expect("lex"), "/A/B");
    assert_eq!(lex_normalize("/a/é").expect("lex"), "/a/é");
}
