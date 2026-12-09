//! `fs.read` / `fs.list` 的断言。
//!
//! 这里测的是**可离线复现的那部分**：切片、编码选择、截断标记、不跟随符号链接。
//! allowlist 与符号链接拒绝的判定在 `execops` 的 `tests_path` / `tests_open` 里，
//! 不重复测第二遍（重复测会让"改一处、红两处"变成常态）。

use std::io::Write;
use std::path::PathBuf;

use proto::FsListParams;

use crate::ops_fs::{encode_payload, list_dir, read_slice};

fn fixture(tag: &str) -> PathBuf {
    let base = execops::state_root().expect("状态目录");
    let dir = base.join(format!("test-fs-{}-{tag}", std::process::id()));
    execops::ensure_dir(&dir).expect("建测试目录");
    dir
}

fn params(max_entries: usize) -> FsListParams {
    FsListParams {
        path: String::new(),
        cwd: None,
        recursive: false,
        max_depth: 1,
        max_entries,
        include_hidden: false,
        include_stat: true,
        order: "name".to_string(),
    }
}

#[test]
fn slice_in_the_middle_of_a_file() {
    let dir = fixture("slice");
    let file = dir.join("a.bin");
    std::fs::write(&file, b"0123456789").expect("写夹具");
    let mut f = std::fs::File::open(&file).expect("open");

    assert_eq!(read_slice(&mut f, 2, 3).expect("slice"), b"234".to_vec());
    std::fs::remove_dir_all(&dir).expect("清理");
}

#[test]
fn slice_clamps_at_eof() {
    let dir = fixture("clamp");
    let file = dir.join("a.bin");
    std::fs::write(&file, b"0123456789").expect("写夹具");
    let mut f = std::fs::File::open(&file).expect("open");

    // 要 100 字节但从 8 开始，只能拿到 2
    assert_eq!(read_slice(&mut f, 8, 100).expect("slice"), b"89".to_vec());
    // 起点已在 EOF 之后 → 空，不是错误
    assert!(read_slice(&mut f, 20, 10).expect("slice").is_empty());
    std::fs::remove_dir_all(&dir).expect("清理");
}

#[test]
fn zero_length_returns_empty() {
    let dir = fixture("zero");
    let file = dir.join("a.bin");
    std::fs::write(&file, b"abc").expect("写夹具");
    let mut f = std::fs::File::open(&file).expect("open");
    assert!(read_slice(&mut f, 0, 0).expect("slice").is_empty());
    std::fs::remove_dir_all(&dir).expect("清理");
}

#[test]
fn auto_encoding_keeps_utf8_as_text() {
    let (data, encoding) = encode_payload("你好".as_bytes(), "auto").expect("auto");
    assert_eq!(encoding, "utf8");
    assert_eq!(data, "你好");
}

#[test]
fn auto_encoding_switches_to_base64_for_binary() {
    // 0xFF 不是合法 UTF-8 起始字节；**绝不**替换成 U+FFFD
    let (data, encoding) = encode_payload(&[0xff, 0x00], "auto").expect("auto");
    assert_eq!(encoding, "base64");
    assert_eq!(data, "/wA=");
    assert!(!data.contains('\u{fffd}'));
}

#[test]
fn explicit_utf8_on_binary_is_an_error_not_a_silent_replacement() {
    let err = encode_payload(&[0xff], "utf8").expect_err("必须报错");
    assert_eq!(err.err, "IO_ERROR");
}

#[test]
fn explicit_base64_always_encodes() {
    let (data, encoding) = encode_payload(b"hi", "base64").expect("base64");
    assert_eq!(encoding, "base64");
    assert_eq!(data, "aGk=");
}

#[test]
fn listing_truncates_at_the_cap() {
    let dir = fixture("truncate");
    for i in 0..5 {
        let mut f = std::fs::File::create(dir.join(format!("f{i}.txt"))).expect("create");
        f.write_all(b"x").expect("write");
    }

    let out = list_dir(&dir, &params(3)).expect("list");
    assert_eq!(out.entries.len(), 3, "不许超过 max_entries");
    assert!(out.truncated, "被截断必须如实标记");
    assert!(out.scanned > 3, "scanned 记录实际扫过的条目数");
    assert_eq!(out.entries[0].name, "f0.txt", "默认按 name 排序");

    std::fs::remove_dir_all(&dir).expect("清理");
}

#[test]
fn listing_below_cap_is_not_truncated() {
    let dir = fixture("no-truncate");
    std::fs::write(dir.join("a.txt"), b"x").expect("write");

    let out = list_dir(&dir, &params(10)).expect("list");
    assert_eq!(out.entries.len(), 1);
    assert!(!out.truncated);

    std::fs::remove_dir_all(&dir).expect("清理");
}

#[test]
fn hidden_entries_are_skipped_by_default() {
    let dir = fixture("hidden");
    std::fs::write(dir.join(".secret"), b"x").expect("write");
    std::fs::write(dir.join("visible"), b"x").expect("write");

    let out = list_dir(&dir, &params(10)).expect("list");
    assert_eq!(out.entries.len(), 1);
    assert_eq!(out.entries[0].name, "visible");
    assert_eq!(out.scanned, 2, "被隐藏规则滤掉的也算扫过");
    assert!(!out.truncated, "滤掉不是截断，两个标记不能混");

    std::fs::remove_dir_all(&dir).expect("清理");
}

#[test]
fn symlink_is_reported_but_never_followed() {
    let dir = fixture("symlink");
    std::fs::write(dir.join("target.txt"), b"x").expect("write");
    std::os::unix::fs::symlink(dir.join("target.txt"), dir.join("link.txt")).expect("symlink");

    let out = list_dir(&dir, &params(10)).expect("list");
    let link = out
        .entries
        .iter()
        .find(|e| e.name == "link.txt")
        .expect("链接条目");
    assert_eq!(link.entry_type, "symlink", "不许跟随成 file");
    assert!(link.link_target.is_some(), "要给原始目标");

    std::fs::remove_dir_all(&dir).expect("清理");
}

#[test]
fn include_stat_false_omits_stat_fields() {
    let dir = fixture("nostat");
    std::fs::write(dir.join("a.txt"), b"x").expect("write");
    let mut p = params(10);
    p.include_stat = false;

    let out = list_dir(&dir, &p).expect("list");
    let e = &out.entries[0];
    assert!(e.size.is_none() && e.mtime_ns.is_none() && e.mode.is_none());

    std::fs::remove_dir_all(&dir).expect("清理");
}
