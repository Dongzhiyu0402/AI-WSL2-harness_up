//! `exec.mounts` 的校验断言。
//!
//! 这组测试存在的理由：挂载是**唯一能让调用方主动扩大沙箱可见范围**的入口，
//! 所以它的每条拒绝路径都必须有测试——否则"看起来很严"的校验可能因为短路顺序
//! 而形同虚设（比如先判 mode 再判 dst，`..` 就能混过去）。

use std::path::PathBuf;

use execops::AllowList;
use proto::{ErrorCode, MountSpec, Reason};

use crate::mounts::mount_plan;

fn home(tag: &str) -> PathBuf {
    let base = execops::state_root().expect("state root");
    let d = base.join(format!("test-mount-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    execops::ensure_dir(&d).expect("mkdir");
    d
}

fn spec(src: &str, dst: Option<&str>, mode: &str) -> MountSpec {
    MountSpec {
        src: src.to_string(),
        dst: dst.map(|s| s.to_string()),
        mode: mode.to_string(),
    }
}

#[test]
fn src_inside_home_is_accepted_with_ro_by_default() {
    let h = home("ok");
    let allow = AllowList::default_from_home(&h);
    let src = h.join(".cargo");
    execops::ensure_dir(&src).expect("mkdir .cargo");

    let plan = mount_plan(&allow, &h, &[spec(&src.display().to_string(), None, "ro")])
        .expect("应接受");
    assert_eq!(plan.len(), 1);
    assert_eq!(plan[0].0, src.display().to_string(), "src 原样");
    assert_eq!(plan[0].1, src.display().to_string(), "dst 缺省等于 src");
    assert_eq!(plan[0].2, false, "默认只读");
    let _ = std::fs::remove_dir_all(&h);
}

#[test]
fn rw_must_be_explicit() {
    let h = home("rw");
    let allow = AllowList::default_from_home(&h);
    let src = h.join(".cargo");
    execops::ensure_dir(&src).expect("mkdir");

    let plan = mount_plan(&allow, &h, &[spec(&src.display().to_string(), None, "rw")])
        .expect("rw 应接受");
    assert!(plan[0].2, "显式 rw 才是可写");
    let _ = std::fs::remove_dir_all(&h);
}

#[test]
fn src_outside_allowlist_is_rejected() {
    let h = home("src-out");
    let allow = AllowList::default_from_home(&h);

    let e = mount_plan(&allow, &h, &[spec("/etc/shadow", None, "ro")]).expect_err("越界必须拒");
    assert_eq!(e.err, ErrorCode::PathNotAllowed.err());
    assert_eq!(e.reason, Some(Reason::OutsideAllowlist));
    let _ = std::fs::remove_dir_all(&h);
}

#[test]
fn dst_outside_home_is_rejected_even_if_src_is_inside() {
    let h = home("dst-out");
    let allow = AllowList::default_from_home(&h);
    let src = h.join(".cargo");
    execops::ensure_dir(&src).expect("mkdir");

    // 这条最关键：src 合法，但把内容挂到 /etc/ssl —— 那会伪造系统文件。
    let e = mount_plan(
        &allow,
        &h,
        &[spec(&src.display().to_string(), Some("/etc/ssl"), "ro")],
    )
    .expect_err("dst 越界必须拒");
    assert_eq!(e.err, ErrorCode::PathNotAllowed.err());
    let _ = std::fs::remove_dir_all(&h);
}

#[test]
fn dotdot_in_dst_is_rejected() {
    let h = home("dotdot");
    let allow = AllowList::default_from_home(&h);
    let src = h.join(".cargo");
    execops::ensure_dir(&src).expect("mkdir");
    let evil = format!("{}/../escape", h.display());

    let e = mount_plan(&allow, &h, &[spec(&src.display().to_string(), Some(&evil), "ro")])
        .expect_err("含 .. 必须拒");
    assert_eq!(e.err, ErrorCode::InvalidParams.err());
    assert_eq!(e.detail.field.as_deref(), Some("mounts.dst"));
    let _ = std::fs::remove_dir_all(&h);
}

#[test]
fn host_root_as_dst_is_rejected() {
    let h = home("root-dst");
    let allow = AllowList::default_from_home(&h);
    let src = h.join(".cargo");
    execops::ensure_dir(&src).expect("mkdir");

    let e = mount_plan(&allow, &h, &[spec(&src.display().to_string(), Some("/"), "ro")])
        .expect_err("dst=/ 必须拒");
    assert_eq!(e.err, ErrorCode::InvalidParams.err());
    let _ = std::fs::remove_dir_all(&h);
}

#[test]
fn unknown_mode_is_rejected_not_defaulted() {
    let h = home("mode");
    let allow = AllowList::default_from_home(&h);
    let src = h.join(".cargo");
    execops::ensure_dir(&src).expect("mkdir");

    // `w` 若被容错成 ro，调用方会以为文件没改动、实际写失败；反过来更糟。
    let e = mount_plan(&allow, &h, &[spec(&src.display().to_string(), None, "w")])
        .expect_err("未知 mode 必须拒");
    assert_eq!(e.err, ErrorCode::InvalidParams.err());
    assert_eq!(e.detail.field.as_deref(), Some("mounts.mode"));
    let _ = std::fs::remove_dir_all(&h);
}

#[test]
fn too_many_mounts_is_rejected() {
    let h = home("count");
    let allow = AllowList::default_from_home(&h);
    let src = h.join(".cargo");
    execops::ensure_dir(&src).expect("mkdir");
    let items: Vec<MountSpec> = (0..17)
        .map(|_| spec(&src.display().to_string(), None, "ro"))
        .collect();

    let e = mount_plan(&allow, &h, &items).expect_err("超上限必须拒");
    assert_eq!(e.err, ErrorCode::PayloadTooLarge.err());
    let _ = std::fs::remove_dir_all(&h);
}
