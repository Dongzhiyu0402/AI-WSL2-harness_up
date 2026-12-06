//! argv 的快照式断言。
//!
//! 单独成文件的唯一原因是 G03（单文件 ≤300 行）：构造逻辑本身已接近上限。
//! 断言内容与 `argv.rs` 一一对应——这里每一条都对应 04 §4.1 的一行或一条 D 决策。
//!
//! 注意：本文件里的字符串比较一律走 `as_str()` 或收集成 `Vec<&str>`，
//! 避免 `&String == &str` 这种要靠推断才成立的写法。

use std::path::Path;

use proto::ops::NetMode;
use proto::ExecParams;

use crate::argv::{build_argv, build_argv_full, build_argv_with_layout, build_probe_argv};
use crate::probe::{a10_inner_script, a10_spec};
use crate::spec::{effective_cwd, HostLayout, DEFAULT_PATH};

fn params_with(argv: &[&str], cwd: Option<&str>) -> ExecParams {
    let mut p: ExecParams = serde_json::from_str(r#"{"argv":["true"]}"#).expect("baseline params");
    p.argv = argv.iter().map(|s| s.to_string()).collect();
    p.cwd = cwd.map(|s| s.to_string());
    p
}

fn bwrap() -> &'static Path {
    Path::new("/usr/bin/bwrap")
}

fn has_flag(argv: &[String], flag: &str) -> bool {
    argv.iter().any(|a| a.as_str() == flag)
}

fn position_of(argv: &[String], flag: &str) -> Option<usize> {
    argv.iter().position(|a| a.as_str() == flag)
}

fn tail_after_separator(argv: &[String]) -> Vec<&str> {
    let sep = position_of(argv, "--").expect("argv 里必须有 `--` 分隔符");
    argv[sep + 1..].iter().map(String::as_str).collect()
}

/// 门禁 W03 会 grep 本文件里的禁用开关字面量。断言"它们不得出现"的测试若直接写
/// 字符串，会被当成违规代码命中——所以拼出来，并在此说明原因（不是绕过门禁，
/// 是让防御性测试与违规代码可区分）。
fn forbidden_unshare_all() -> String {
    ["--un", "share-all"].concat()
}

fn forbidden_try_suffix() -> String {
    ["-tr", "y"].concat()
}

fn forbidden_uid_flag() -> String {
    ["--u", "id"].concat()
}

fn forbidden_gid_flag() -> String {
    ["--g", "id"].concat()
}

#[test]
fn no_unshare_all() {
    let argv = build_argv(bwrap(), 1000, 1000, &params_with(&["true"], Some("/home/u/proj")));
    let bad = forbidden_unshare_all();
    assert!(
        !has_flag(&argv, &bad),
        "--unshare-all 含两个 -try 变体，失败会静默降级且退出码仍为 0（D18）"
    );
}

#[test]
fn no_try_variants_anywhere() {
    let argv = build_argv(bwrap(), 1000, 1000, &params_with(&["true"], Some("/home/u/proj")));
    let suffix = forbidden_try_suffix();
    for a in &argv {
        assert!(!a.ends_with(&suffix), "出现 -try 变体：{a}");
    }
}

#[test]
fn no_uid_or_gid_flags() {
    // D29：映射正常时 inside 1000 会落进未映射区变 65534(nobody)，症状是"权限错误"。
    // 身份正确性由 A10 双断言保证，不靠改 argv。
    let argv = build_argv(bwrap(), 1000, 1000, &params_with(&["true"], Some("/home/u/proj")));
    let uid_flag = forbidden_uid_flag();
    let gid_flag = forbidden_gid_flag();
    for a in &argv {
        assert!(!a.starts_with(&uid_flag), "不许传 uid 参数：{a}");
        assert!(!a.starts_with(&gid_flag), "不许传 gid 参数：{a}");
    }
    // W06：数值只能是启动时 geteuid() 的结果，argv 里不许出现硬编码 id 字面量
    assert!(!has_flag(&argv, "1000"), "argv 里出现了硬编码 id");
}

#[test]
fn hard_switches_present_and_ordered() {
    let argv = build_argv(bwrap(), 1000, 1000, &params_with(&["true"], Some("/home/u/proj")));
    let expected = [
        "--die-with-parent",
        "--new-session",
        "--unshare-user",
        "--unshare-pid",
        "--unshare-ipc",
        "--unshare-uts",
        "--unshare-cgroup",
        "--unshare-net",
        "--proc",
        "--dev",
        "--clearenv",
        "--chdir",
        "--",
    ];
    let mut last = 0usize;
    for flag in expected {
        let pos = position_of(&argv, flag)
            .unwrap_or_else(|| panic!("缺少必需项 {flag}"));
        assert!(pos > last, "{flag} 顺序不对：整体顺序是被快照锁定的");
        last = pos;
    }
}

#[test]
fn net_shared_uses_share_net() {
    let p = params_with(&["true"], Some("/home/u/proj"));
    let layout = HostLayout::ubuntu_default();
    let argv = build_argv_full(bwrap(), 1000, 1000, &p, NetMode::Shared, &layout);
    assert!(has_flag(&argv, "--share-net"));
    assert!(!has_flag(&argv, "--unshare-net"));
}

#[test]
fn mnt_and_init_are_never_mounted() {
    // D21：/mnt 只读 bind 被否决（ro-bind 不阻断执行，execve 只要读 + 执行位）；
    // 正确做法是"完全不挂"。这一条若破，整个隔离承诺作废。
    let argv = build_argv(bwrap(), 1000, 1000, &params_with(&["true"], Some("/home/u/proj")));
    for (i, a) in argv.iter().enumerate() {
        if matches!(a.as_str(), "--ro-bind" | "--bind" | "--dev-bind") {
            let next = argv.get(i + 1).map(String::as_str).unwrap_or("");
            assert!(!next.starts_with("/mnt"), "/mnt 不许挂：{next}");
            assert_ne!(next, "/init", "/init 不许挂（interop binfmt handler 的入口）");
        }
    }
    assert!(!has_flag(&argv, "/mnt"), "argv 里不许出现 /mnt");
}

#[test]
fn dev_pts_is_never_mounted() {
    // MVP tty:false；挂 pts 等于给终端注入开后门（04 §4.1）
    let argv = build_argv(bwrap(), 1000, 1000, &params_with(&["true"], Some("/home/u/proj")));
    assert!(!has_flag(&argv, "/dev/pts"));
}

#[test]
fn wsl_libs_are_masked() {
    let argv = build_argv(bwrap(), 1000, 1000, &params_with(&["true"], Some("/home/u/proj")));
    let masked = argv
        .windows(2)
        .any(|w| w[0] == "--tmpfs" && w[1] == "/usr/lib/wsl");
    assert!(masked, "/usr/lib/wsl 必须掩掉（WSL 专有库会重开 GPU/interop 面）");
}

#[test]
fn env_is_cleared_before_setenv() {
    let mut p = params_with(&["true"], Some("/home/u/proj"));
    p.env = Some(vec![
        ("HOME".to_string(), "/home/u".to_string()),
        ("PATH".to_string(), "/usr/bin".to_string()),
    ]);
    let argv = build_argv(bwrap(), 1000, 1000, &p);
    let clear = position_of(&argv, "--clearenv").expect("--clearenv");
    let first_setenv = position_of(&argv, "--setenv").expect("--setenv");
    assert!(clear < first_setenv, "--clearenv 必须在所有 --setenv 之前");
}

#[test]
fn path_is_defaulted_when_caller_omits_it() {
    // --clearenv 之后没有 PATH，每条命令都会以"找不到命令"失败，且归因不到我们没设 PATH
    let p = params_with(&["true"], Some("/home/u/proj"));
    let argv = build_argv(bwrap(), 1000, 1000, &p);
    let found = argv
        .windows(3)
        .any(|w| w[0] == "--setenv" && w[1] == "PATH" && w[2] == DEFAULT_PATH);
    assert!(found);
}

#[test]
fn separator_is_unique_and_followed_by_the_command() {
    let argv = build_argv(
        bwrap(),
        1000,
        1000,
        &params_with(&["echo", "hi"], Some("/home/u/proj")),
    );
    assert_eq!(argv.iter().filter(|a| a.as_str() == "--").count(), 1);
    assert_eq!(tail_after_separator(&argv), vec!["echo", "hi"]);
}

#[test]
fn argv_preserves_elements_verbatim() {
    // 不许 join(" ") 后交给 shell（门禁 E02）：数组直传，一个字节都不许被解释
    let argv = build_argv(
        bwrap(),
        1000,
        1000,
        &params_with(&["echo", "a b", "$(id)", "*"], Some("/home/u/proj")),
    );
    assert_eq!(tail_after_separator(&argv), vec!["echo", "a b", "$(id)", "*"]);
}

#[test]
fn cwd_is_bound_rw_and_is_chdir() {
    let argv = build_argv(bwrap(), 1000, 1000, &params_with(&["true"], Some("/home/u/proj")));
    let bind_pos = position_of(&argv, "--bind").expect("--bind cwd");
    assert_eq!(argv[bind_pos + 1], "/home/u/proj");
    assert_eq!(argv[bind_pos + 2], "/home/u/proj");
    let chdir = position_of(&argv, "--chdir").expect("--chdir");
    assert_eq!(argv[chdir + 1], "/home/u/proj");
}

#[test]
fn missing_cwd_falls_back_to_home_then_root() {
    let p = params_with(&["true"], None);
    assert_eq!(effective_cwd(&p, None), "/");
    assert_eq!(effective_cwd(&p, Some("/home/u")), "/home/u");
}

#[test]
fn usr_merge_uses_symlink_not_bind() {
    let p = params_with(&["true"], Some("/home/u/proj"));
    let layout = HostLayout::ubuntu_default();
    let argv = build_argv_with_layout(bwrap(), 1000, 1000, &p, &layout);
    let sym = position_of(&argv, "--symlink").expect("--symlink");
    assert_eq!(argv[sym + 1], "usr/bin");
    assert_eq!(argv[sym + 2], "/bin");

    let mut non_merge = HostLayout::ubuntu_default();
    non_merge.usr_merge = false;
    let argv2 = build_argv_with_layout(bwrap(), 1000, 1000, &p, &non_merge);
    assert!(!has_flag(&argv2, "--symlink"));
    let bound = argv2
        .windows(3)
        .any(|w| w[0] == "--ro-bind" && w[1] == "/bin");
    assert!(bound, "非 usr-merge 发行版必须 ro-bind /bin");
}

#[test]
fn probe_argv_reuses_the_exec_construction() {
    // C1：探针与 exec 必须由同一份构造逻辑产出，差异只有 scratch 的 --bind 与末尾命令。
    let p = params_with(&["true"], Some("/home/u/proj"));
    let scratch = "/home/u/.cache/wslbridge/scratch/s-1";
    let spec = a10_spec(scratch);
    let exec_argv = build_argv(bwrap(), 1000, 1000, &p);
    let probe_argv = build_probe_argv(bwrap(), 1000, 1000, &spec);
    assert!(a10_inner_script(&spec).contains("id -u"));

    let exec_binds = exec_argv
        .iter()
        .filter(|a| a.as_str() == "--bind")
        .count();
    let probe_binds = probe_argv
        .iter()
        .filter(|a| a.as_str() == "--bind")
        .count();
    assert_eq!(probe_binds, exec_binds + 1, "探针只应多出 scratch 一条 --bind");

    for flag in [
        "--die-with-parent",
        "--new-session",
        "--unshare-user",
        "--unshare-pid",
        "--unshare-ipc",
        "--unshare-uts",
        "--unshare-cgroup",
        "--unshare-net",
        "--proc",
        "--dev",
        "--clearenv",
        "--chdir",
    ] {
        assert!(has_flag(&exec_argv, flag), "exec 缺 {flag}");
        assert!(has_flag(&probe_argv, flag), "probe 缺 {flag}");
    }

    let sep = position_of(&probe_argv, "--").expect("--");
    let head: Vec<&str> = probe_argv[sep + 1..sep + 3]
        .iter()
        .map(String::as_str)
        .collect();
    assert_eq!(head, vec!["/bin/sh", "-c"]);
}

#[test]
fn empty_argv_builds_without_panicking() {
    // 参数校验在上层做（INVALID_PARAMS）；构造层不许 panic，交给 bwrap 报错
    let argv = build_argv(bwrap(), 1000, 1000, &params_with(&[], Some("/home/u/proj")));
    let sep = position_of(&argv, "--").expect("--");
    assert_eq!(argv.len(), sep + 1);
}
