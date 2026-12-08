//! `spawn::run` 的行为断言（**会真的起进程**，所以只在 `cargo test` 里跑）。
//!
//! 四条纪律各有一条对应用例：正交事实、非 0 退出不是 error、超时整组回收、输出截断不丢真实长度。

use std::time::Duration;

use super::*;

fn sh(script: &str) -> Vec<String> {
    vec!["/bin/sh".to_string(), "-c".to_string(), script.to_string()]
}

/// 载荷断言走 `decode`（与生产同一条路径），不走诊断用的宽松转换。
fn text(bytes: &[u8]) -> String {
    decode(bytes).0
}

#[test]
fn exit_zero_is_clean() {
    let out = run(&sh("exit 0"), None, Duration::from_secs(10), 4096).expect("spawn");
    assert_eq!(out.exit_code, Some(0));
    assert!(!out.timed_out);
    assert!(out.signal.is_none());
}

#[test]
fn nonzero_exit_is_a_result_not_an_error() {
    // D16：非 0 退出码是正常结果，不许在这里变成 Err
    let out = run(&sh("exit 3"), None, Duration::from_secs(10), 4096).expect("spawn");
    assert_eq!(out.exit_code, Some(3));
    assert!(!out.timed_out);
    assert!(out.signal.is_none(), "自己 exit 不是被信号杀死");
}

#[test]
fn stdout_is_collected() {
    let out = run(&sh("printf hi"), None, Duration::from_secs(10), 4096).expect("spawn");
    assert_eq!(text(&out.stdout), "hi");
    assert_eq!(out.stdout_len, 2);
}

#[test]
fn stderr_is_collected_separately() {
    let out = run(&sh("printf oops 1>&2"), None, Duration::from_secs(10), 4096).expect("spawn");
    assert!(out.stdout.is_empty());
    assert_eq!(text(&out.stderr), "oops");
}

#[test]
fn stdin_is_written_to_the_child() {
    let out = run(
        &sh("cat"),
        Some(b"abc".to_vec()),
        Duration::from_secs(10),
        4096,
    )
    .expect("spawn");
    assert_eq!(text(&out.stdout), "abc");
    assert!(out.stdin_write_error.is_none());
}

#[test]
fn timeout_kills_the_group_and_reports_three_facts() {
    // 04 §9 步 14 的形状：timed_out=true + exit_code=124 + signal=SIGKILL
    let out = run(&sh("sleep 5"), None, Duration::from_millis(300), 4096).expect("spawn");
    assert!(out.timed_out, "必须报超时");
    assert_eq!(out.exit_code, Some(124), "超时的 exit_code 固定 124");
    assert_eq!(out.signal, Some(libc::SIGKILL), "超时是整组 SIGKILL");
    assert!(
        out.duration < Duration::from_secs(4),
        "不许等被执行的命令自己结束（把 sleep 5 等完了说明 kill 没生效）"
    );
}

#[test]
fn timeout_keeps_partial_output() {
    // 「既超时又产出了部分输出」是真实情况，必须能表达（04 §2.2 正交事实规则）
    let out = run(
        &sh("printf before; sleep 5"),
        None,
        Duration::from_millis(300),
        4096,
    )
    .expect("spawn");
    assert!(out.timed_out);
    assert_eq!(text(&out.stdout), "before", "已收集的部分不许丢");
}

#[test]
fn truncation_keeps_true_total_bytes() {
    let out = run(
        &sh("head -c 200000 /dev/zero"),
        None,
        Duration::from_secs(20),
        1024,
    )
    .expect("spawn");
    assert_eq!(out.stdout.len(), 1024, "内存必须被上限卡住");
    assert_eq!(out.stdout_len, 200_000, "真实总字节必须是 200000");
}

#[test]
fn signal_death_is_reported_not_masked() {
    // 命令自杀（SIGTERM）→ timed_out 必须仍然是 false，只有 signal 有值
    let out = run(&sh("kill -TERM $$"), None, Duration::from_secs(10), 4096).expect("spawn");
    assert!(!out.timed_out, "自己发的信号不是我们的超时");
    assert_eq!(out.signal, Some(libc::SIGTERM));
    assert_eq!(signal_to_name(out.signal).as_deref(), Some("SIGTERM"));
}

#[test]
fn empty_argv_is_rejected_without_spawning() {
    assert!(matches!(
        run(&[], None, Duration::from_secs(1), 16),
        Err(SpawnError::EmptyArgv)
    ));
}

#[test]
fn missing_binary_maps_to_io_error() {
    // 归一化的第一层：不存在的可执行文件 → io 错误（上层再变 SPAWN_FAILED）
    let argv = vec!["/definitely/not/a/binary".to_string()];
    assert!(matches!(
        run(&argv, None, Duration::from_secs(1), 16),
        Err(SpawnError::Io(_))
    ));
}

#[test]
fn invalid_utf8_goes_to_base64_never_lossy() {
    // 04 §2.3：绝不静默替换非法字节。0xFF 不是合法 UTF-8 起始字节。
    let out = run(&sh(r"printf '\377'"), None, Duration::from_secs(10), 4096).expect("spawn");
    assert_eq!(out.stdout, vec![0xff]);

    let (payload, encoding) = decode(&out.stdout);
    assert_eq!(encoding, proto::PayloadEncoding::Base64);
    assert_eq!(payload, "/w==", "必须是原始字节的 base64，不是 U+FFFD");
    assert!(
        !payload.contains('\u{fffd}'),
        "出现替换字符就说明走了 lossy"
    );
}

#[test]
fn valid_utf8_stays_text() {
    let (payload, encoding) = decode("你好".as_bytes());
    assert_eq!(encoding, proto::PayloadEncoding::Utf8);
    assert_eq!(payload, "你好");
}
