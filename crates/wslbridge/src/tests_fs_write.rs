//! `fs.write` 的断言。
//!
//! 测的是**离线可复现的部分**：原子替换、临时文件清理、权限位、etag 语义、
//! base64 入参、以及三条拒绝路径（stream / 缺父目录 / etag 不匹配）。
//! allowlist 与符号链接判定在 `execops` 的 tests 里，不重复测第二遍。

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use execops::AllowList;
use sandbox::{CallerIdentity, HostLayout};
use proto::{DistroInfo, ErrorCode, LimitsInfo, NetMode, Reason};

use crate::app::App;
use crate::ops_fs_write::write;

fn fixture(tag: &str) -> PathBuf {
    let base = execops::state_root().expect("状态目录");
    let dir = base.join(format!("test-fsw-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    execops::ensure_dir(&dir).expect("建测试目录");
    dir
}

/// 构造一个**只用于 fs.* 测试**的 App：沙箱 readiness 明确是 Err，
/// 因为 fs 不走 bwrap（04 §5.2），这里也顺便证明它确实不依赖沙箱。
fn app_for(home: &Path) -> App {
    App {
        caller: CallerIdentity::new(unsafe { libc::geteuid() }, unsafe { libc::getegid() }),
        layout: HostLayout::ubuntu_default(),
        limits: LimitsInfo::with_argv_total(1_048_576),
        distro: DistroInfo {
            name: "Ubuntu".into(),
            version_id: Some("24.04".into()),
            kernel: "test".into(),
            arch: "x86_64".into(),
            wsl_version: 2,
        },
        net: NetMode::Isolated,
        allow: AllowList::default_from_home(home),
        bound_distro: "Ubuntu-24.04".into(),
        readiness: Err(Box::new(
            proto::ErrorData::new(ErrorCode::SandboxUnavailable).message("fs 不需要沙箱"),
        )),
    }
}

fn call(app: &App, json: &str) -> Result<serde_json::Value, Box<proto::ErrorData>> {
    let v: serde_json::Value = serde_json::from_str(json).expect("json");
    write(app, &v)
}

#[test]
fn writes_new_file_and_reports_created() {
    let dir = fixture("new");
    let app = app_for(&dir);
    let target = dir.join("a.txt");
    let body = format!(r#"{{"path":"{}","data":"hello"}}"#, target.display());

    let out = call(&app, &body).expect("写成功");
    assert_eq!(out["bytes"], 5);
    assert_eq!(out["created"], true);
    assert_eq!(std::fs::read_to_string(&target).expect("读回"), "hello");
    assert!(
        out["etag"].as_str().expect("etag").starts_with("5:"),
        "etag 必须是 <size>:<mtime_ns>:<inode>"
    );

    // 再写一次：created 必须是 false
    let out2 = call(&app, &body).expect("覆盖成功");
    assert_eq!(out2["created"], false);
}

#[test]
fn no_temp_file_is_left_behind() {
    let dir = fixture("clean");
    let app = app_for(&dir);
    let target = dir.join("b.txt");
    let body = format!(r#"{{"path":"{}","data":"x"}}"#, target.display());
    call(&app, &body).expect("写成功");

    let leftovers: Vec<String> = std::fs::read_dir(&dir)
        .expect("读目录")
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains("wslbridge-tmp"))
        .collect();
    assert!(leftovers.is_empty(), "残留临时文件: {leftovers:?}");
}

#[test]
fn applies_requested_mode() {
    let dir = fixture("mode");
    let app = app_for(&dir);
    let target = dir.join("c.sh");
    let body = format!(
        // 用 r## 定界：内容里有 `"#!`（shebang），而 r#"..."# 的结束标记正是 `"#`，
        // 会提前截断字符串 —— 实测就是这么红的。
        r##"{{"path":"{}","data":"#!/bin/sh\n","mode":493}}"##,
        target.display()
    );
    call(&app, &body).expect("写成功");
    let mode = std::fs::metadata(&target).expect("stat").permissions().mode() & 0o7777;
    assert_eq!(mode, 0o755, "493 = 0o755");
}

#[test]
fn base64_payload_is_decoded_strictly() {
    let dir = fixture("b64");
    let app = app_for(&dir);
    let target = dir.join("bin.dat");
    let body = format!(
        r#"{{"path":"{}","data":"AP8=","encoding":"base64"}}"#,
        target.display()
    );
    call(&app, &body).expect("写成功");
    assert_eq!(std::fs::read(&target).expect("读回"), vec![0x00, 0xff]);

    // 非法 base64 必须拒绝，且不许把"部分解出来的"写进去
    let bad = format!(
        r#"{{"path":"{}","data":"AP8","encoding":"base64"}}"#,
        target.display()
    );
    let err = call(&app, &bad).expect_err("长度不是 4 的倍数必须拒");
    assert_eq!(err.err, "INVALID_PARAMS");
    assert_eq!(std::fs::read(&target).expect("读回"), vec![0x00, 0xff], "失败不许改动目标");
}

#[test]
fn missing_parent_is_rejected_not_created() {
    let dir = fixture("noparent");
    let app = app_for(&dir);
    let target = dir.join("no-such-dir").join("a.txt");
    let body = format!(r#"{{"path":"{}","data":"x"}}"#, target.display());

    let err = call(&app, &body).expect_err("父目录缺失应拒绝");
    assert_eq!(err.err, ErrorCode::IoError.err());
    assert_eq!(err.reason, Some(Reason::NoParent));
    assert!(!target.parent().expect("parent").exists(), "不许自动建目录");

    // create_parents=true 才允许建
    let ok = format!(
        r#"{{"path":"{}","data":"x","create_parents":true}}"#,
        target.display()
    );
    call(&app, &ok).expect("允许建父目录");
    assert!(target.exists());
}

#[test]
fn etag_mismatch_blocks_the_write() {
    let dir = fixture("etag");
    let app = app_for(&dir);
    let target = dir.join("d.txt");
    let body = format!(r#"{{"path":"{}","data":"v1"}}"#, target.display());
    call(&app, &body).expect("初版");

    // 用一个错的 etag 去写：必须拒绝，且**目标内容不变**
    let bad = format!(
        r#"{{"path":"{}","data":"v2","expect_etag":"0:0:0"}}"#,
        target.display()
    );
    let err = call(&app, &bad).expect_err("etag 不匹配必须拒");
    assert_eq!(err.reason, Some(Reason::EtagMismatch));
    assert_eq!(std::fs::read_to_string(&target).expect("读回"), "v1");

    // 目标不存在时带 expect_etag 也算 mismatch
    let ghost = dir.join("ghost.txt");
    let ghost_body = format!(
        r#"{{"path":"{}","data":"x","expect_etag":"1:2:3"}}"#,
        ghost.display()
    );
    let err2 = call(&app, &ghost_body).expect_err("目标缺失也是 mismatch");
    assert_eq!(err2.reason, Some(Reason::EtagMismatch));
    assert!(!ghost.exists());
}

#[test]
fn stream_mode_is_explicitly_unsupported() {
    let dir = fixture("stream");
    let app = app_for(&dir);
    let target = dir.join("big.bin");
    let body = format!(
        r#"{{"path":"{}","write_mode":"stream","phase":"begin"}}"#,
        target.display()
    );
    let err = call(&app, &body).expect_err("stream 必须明确拒绝");
    assert_eq!(err.err, ErrorCode::Unsupported.err());
    assert!(!target.exists(), "被拒绝的请求不许产生文件");
}

#[test]
fn writing_onto_a_directory_is_not_regular() {
    let dir = fixture("isdir");
    let app = app_for(&dir);
    let target = dir.join("sub");
    execops::ensure_dir(&target).expect("建子目录");
    let body = format!(r#"{{"path":"{}","data":"x"}}"#, target.display());

    let err = call(&app, &body).expect_err("目标是目录应拒绝");
    assert_eq!(err.reason, Some(Reason::NotRegular));
}

#[test]
fn path_outside_allowlist_is_rejected() {
    let dir = fixture("outside");
    let app = app_for(&dir);
    let body = r#"{"path":"/etc/wslbridge-should-not-exist","data":"x"}"#;
    let err = call(&app, body).expect_err("越界必须拒绝");
    assert_eq!(err.err, ErrorCode::PathNotAllowed.err());
    assert!(!Path::new("/etc/wslbridge-should-not-exist").exists());
}
