//! 应用状态：启动期把所有"只该做一次"的事做完，然后把它冻起来。
//!
//! 三条设计约束：
//! 1. **A10 只在启动时跑一次并缓存**：它是 5 ms 级的 spawn，每次 `hello` 都重跑
//!    会让握手变成 75 ms 级的开销——那正是本项目要消灭的东西。
//! 2. **判定结果存成 `Result`，不是 `bool`**：沙箱不可用时 `hello` 与 `exec` 都要回
//!    **同一个** `ErrorData`（同一个 `err` + `reason`），不能让两处各拼一份。
//! 3. **启动失败不 exit**：`04` §9 步 11 要求 `hello` 自己把 `BWRAP_MISSING` 报出去。
//!    进程直接退出的话，客户端只会看到 EOF，分不清"没装 bwrap"与"后端崩了"。

use std::path::{Path, PathBuf};

use execops::path::AllowList;
use execops::PinnedBwrap;
use proto::ops::hello::AssertionResult;
use proto::{
    Assertions, DistroInfo, ErrorCode, ErrorData, LimitsInfo, NetMode,
};
use sandbox::{CallerIdentity, HostLayout};

use crate::logging;

/// 沙箱可用时的一切前置物。拿到它意味着 F1/F2/A10 全过。
pub struct Ready {
    pub bwrap: PinnedBwrap,
    /// `full` —— T0 只覆盖 F1/F2/A10；A1–A9 未实现，见 [`bring_up_sandbox`] 的说明。
    pub level: &'static str,
    pub assertions: Assertions,
    /// `/etc` 三例外算好的覆盖（04 §4.4）：resolv.conf / hosts 的副本、被掩掉的 preload。
    /// 启动时算一次并复用——每次 exec 都复制两份文件会拖慢 2.5ms 的路径。
    pub etc: execops::EtcOverrides,
}

pub struct App {
    pub caller: CallerIdentity,
    pub layout: HostLayout,
    pub limits: LimitsInfo,
    pub distro: DistroInfo,
    pub net: NetMode,
    /// fs.* 的唯一防线（04 §5.2）：`fs` 不走 bwrap，allowlist 错了就是越权读文件。
    pub allow: AllowList,
    /// 本后端绑定的发行版名，用于 `\\wsl.localhost\<distro>\…` 的比对。
    pub bound_distro: String,
    /// `Ok` = 沙箱可用；`Err` = 所有 `exec` 都返回它，一次都不 spawn（D08 fail-closed）。
    pub readiness: Result<Ready, Box<ErrorData>>,
}

/// 启动序列。**任何一步失败都不退出进程**，只把结论记进 `readiness`。
pub fn bootstrap(bwrap_arg: Option<PathBuf>, net_choice: crate::cli::NetChoice) -> App {
    // SAFETY: geteuid/getegid 无参数、无别名，任何时刻调用都安全。
    let caller = CallerIdentity::new(unsafe { libc::geteuid() }, unsafe { libc::getegid() });
    let layout = probe_layout();
    let distro = probe_distro();
    let limits = LimitsInfo::with_argv_total(argv_total_cap());
    let allow = build_allowlist();
    let bound_distro = bound_distro_name(&distro.name);

    let readiness = bring_up_sandbox(bwrap_arg.as_deref(), caller, &layout);

    // 网络模式（04 §4.2）：T1 还没有 `session.open`，先用进程级 `--net` 代替。
    // `shared` 必须留审计痕——它是"数据可能离开沙箱"的唯一开关。
    let net = match net_choice {
        crate::cli::NetChoice::Isolated => NetMode::Isolated,
        crate::cli::NetChoice::Shared => NetMode::Shared,
    };
    if net == NetMode::Shared {
        logging::line(
            "net_shared",
            "sandbox can reach the network; data can leave the sandbox (CLI --net shared)",
        );
    }

    App {
        caller,
        layout,
        limits,
        distro,
        net,
        allow,
        bound_distro,
        readiness,
    }
}

/// D12 案 A 的默认 allowlist：`roots=[$HOME]` + 8 条 deny。
///
/// `HOME` 缺失时给**空 roots**（而非 `/`）：所有 `fs.*` 都会 `PATH_NOT_ALLOWED`。
/// 这是 fail-closed 的方向——宁可全拒，也不许因为环境异常把整盘放出去。
fn build_allowlist() -> AllowList {
    match std::env::var_os("HOME") {
        Some(home) if !home.is_empty() => AllowList::default_from_home(Path::new(&home)),
        _ => {
            logging::line(
                "no_home",
                "HOME is not set; allowlist is empty, every fs.* call will be denied",
            );
            AllowList::new(
                PathBuf::from("/"),
                Vec::new(),
                Vec::new(),
            )
        }
    }
}

/// WSL 的发行版名（`\\wsl.localhost\<name>\…` 与它比）。环境没给就退回 os-release 的 NAME。
fn bound_distro_name(fallback: &str) -> String {
    match std::env::var("WSL_DISTRO_NAME") {
        Ok(v) if !v.is_empty() => v,
        _ => fallback.to_string(),
    }
}

/// F1（bwrap 存在 + 版本）→ F2（真能建 userns）→ A10（uid 映射往返）。
///
/// **A1–A9 未实现**（04 §4.6 的 interop 断言，属 M2）。所以这里的 `level = "full"`
/// 只覆盖 F1/F2/A10 三条——`hello.assertions.checked` 会把实际跑过的三条列出来，
/// 让调用方看得见"哪些跑过、哪些没跑"。对外表述必须与此一致，否则越界（W05）。
fn bring_up_sandbox(
    bwrap_arg: Option<&Path>,
    caller: CallerIdentity,
    layout: &HostLayout,
) -> Result<Ready, Box<ErrorData>> {
    let mut checked: Vec<AssertionResult> = Vec::new();

    let resolved = execops::resolve_bwrap(bwrap_arg)?;
    let bwrap = execops::verify_version(&resolved)?;
    checked.push(AssertionResult {
        name: "F1".to_string(),
        ok: true,
        detail: Some(format!(
            "{} via {} (realpath pinned)",
            bwrap.version,
            bwrap.resolved_by_str()
        )),
    });

    execops::f2_hard_switch(&bwrap, caller, layout)?;
    checked.push(AssertionResult {
        name: "F2".to_string(),
        ok: true,
        detail: Some("hard-switch userns brought up".to_string()),
    });

    let root = execops::state_root().map_err(|e| internal(e.to_string()))?;
    let scratch = execops::scratch_dir(&root, &execops::new_session_id())
        .map_err(|e| internal(e.to_string()))?;

    // cwd 传 `/`：`sandbox` 会因此只加 scratch 一条可写 bind（cwd=`/` 被守卫拒掉），
    // 探针不需要任何项目目录可见。
    let outcome = execops::run_uid_assert(&bwrap, caller, layout, &scratch, Path::new("/"));
    if let Some(err) = execops::uid_assert_error(&outcome) {
        checked.push(AssertionResult {
            name: "A10".to_string(),
            ok: false,
            detail: Some(err.message.clone()),
        });
        logging::line(
            "sandbox_dead",
            &format!("A10 failed: {} ({:?})", err.message, err.reason),
        );
        return Err(Box::new(err));
    }
    checked.push(AssertionResult {
        name: "A10".to_string(),
        ok: true,
        detail: Some(format!("file owner == inside id -u == {}", caller.uid)),
    });

    // `/etc` 清单（04 §4.4）：沙箱里 /etc 是 tmpfs，所以这份清单就是沙箱 /etc 的全部内容。
    // 启动时算一次；为空时 `sandbox` 会自动回退成整目录 bind（见 argv.rs 的说明）。
    let etc = match execops::state_root() {
        Ok(root) => execops::prepare_etc(&root),
        Err(_) => execops::EtcOverrides::default(),
    };
    if let Some(msg) = execops::etc_describe_masked(&etc) {
        logging::line("etc_override", &msg);
    }
    // 18 条逐项日志太吵，且真正需要留痕的只有"复制了内容的那几个"（它们脱离了宿主路径）。
    if !etc.binds.is_empty() {
        logging::line(
            "etc_manifest",
            &format!("{} entries bound into sandbox /etc (tmpfs)", etc.binds.len()),
        );
    }
    // 只对"复制来源不在 /etc 或 /usr 下"的那些留痕：它们脱离了宿主原路径，
    // 是排查"为什么沙箱里的这个文件和宿主不一样"的唯一线索。
    for (host, dst) in &etc.binds {
        if !host.starts_with("/etc/") && !host.starts_with("/usr/") {
            logging::line("etc_copied", &format!("{dst} <- {host}"));
        }
    }

    Ok(Ready {
        bwrap,
        level: "full",
        assertions: Assertions {
            probe_ok: true,
            checked,
        },
        etc,
    })
}

/// D27：`min(1 MiB, RLIMIT_STACK/4)`，运行时读。
fn argv_total_cap() -> u64 {
    match execops::effective_argv_total() {
        Ok(v) => v,
        Err(e) => {
            logging::line("rlimit_unavailable", &e.to_string());
            // 读不到就取两者中**较小**的那个（1 MiB），绝不放过去超过内核限制的值。
            proto::clamp_argv_total(proto::limits::RLIM_INFINITY_U64)
        }
    }
}

/// 宿主目录布局。用 `symlink_metadata` 是因为 `/bin` 在 usr-merge 发行版上是**符号链接**，
/// `metadata` 会跟随链接而看不出这一点。
fn probe_layout() -> HostLayout {
    let is_symlink = |p: &str| {
        std::fs::symlink_metadata(p)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false)
    };
    let exists = |p: &str| Path::new(p).exists();

    HostLayout {
        usr_merge: is_symlink("/bin"),
        has_lib64: exists("/lib64") || exists("/usr/lib64"),
        has_lib32: exists("/lib32") || exists("/usr/lib32"),
        has_libx32: exists("/libx32") || exists("/usr/libx32"),
        has_usr_lib_wsl: exists("/usr/lib/wsl"),
    }
}

/// 发行版信息。全部来自真实文件，不填估计值（`04` §5.6 的 X10：估计值即 FAIL）。
fn probe_distro() -> DistroInfo {
    let os_release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    let name = os_release_value(&os_release, "NAME").unwrap_or_else(|| "unknown".to_string());
    let version_id = os_release_value(&os_release, "VERSION_ID");
    let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease")
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "unknown".to_string());

    // WSL 版本只做粗判定：内核串里带 WSL2 就是 2，带 microsoft 但没标版本记 1。
    let wsl_version = if kernel.contains("WSL2") {
        2
    } else if kernel.to_lowercase().contains("microsoft") {
        1
    } else {
        0
    };

    DistroInfo {
        name,
        version_id,
        kernel,
        arch: std::env::consts::ARCH.to_string(),
        wsl_version,
    }
}

/// 从 `os-release` 的 `KEY="值"` / `KEY=值` 里取值。
///
/// 注意 `split_once` 用 `if let` 而不是 `?`：`os-release` 里可能有空行或注释行，
/// 用 `?` 会让第一条不含 `=` 的行**直接终止整个解析**（与 `parse_version` 同一个坑）。
fn os_release_value(text: &str, key: &str) -> Option<String> {
    for line in text.lines() {
        if let Some((k, v)) = line.split_once('=') {
            if k.trim() == key {
                return Some(v.trim().trim_matches('"').to_string());
            }
        }
    }
    None
}

fn internal(msg: String) -> Box<ErrorData> {
    Box::new(ErrorData::new(ErrorCode::Internal).message(msg))
}
