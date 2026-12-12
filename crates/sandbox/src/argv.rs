//! bwrap argv 构造（04 §4.1 的完整参数表）。
//!
//! 顺序是**固定的**，因为它是被快照锁定的对象：改一个字符就要有 diff 留痕。
//! 顺序：生命周期 → 命名空间 → 网络 → 身份标识 → capability → 伪文件系统
//! → 只读挂载 → 掩蔽项 → 可写挂载 → 环境 → 工作目录 → `--` → 具体命令。
//!
//! 快照断言在 `tests_argv.rs`（G03 要求单文件 ≤300 行，测试另置一文件但仍属同一 crate）。

use std::path::Path;

use proto::ops::NetMode;
use proto::ExecParams;

use crate::probe::{a10_inner_script, UidProbeSpec};
use crate::spec::{
    effective_cwd, effective_env, net_mode_for_t0, CallerIdentity, HostLayout, ProbeSpec,
    DEFAULT_PATH, SANDBOX_HOSTNAME,
};

/// 一次 argv 构造的全部输入。三个 `pub` 入口最终都收束到 [`compose`]。
struct Plan<'a> {
    caller: CallerIdentity,
    layout: &'a HostLayout,
    net: NetMode,
    cwd: &'a str,
    env: &'a [(String, String)],
    /// 额外可写 bind（A10 探针的 scratch 走这里）。
    extra_binds: &'a [String],
    /// `/etc` 的逐文件只读覆盖（04 §4.4）：`(宿主路径, 沙箱内目标)`。
    /// **必须排在 `--ro-bind /etc /etc` 之后**，否则会被整目录 bind 盖掉。
    etc_binds: &'a [(String, String)],
}

/// exec 的 argv。T0 默认：Ubuntu-24.04 布局 + `isolated` 网络。
pub fn build_argv(bwrap: &Path, caller_uid: u32, caller_gid: u32, p: &ExecParams) -> Vec<String> {
    build_argv_with_layout(
        bwrap,
        caller_uid,
        caller_gid,
        p,
        &HostLayout::ubuntu_default(),
    )
}

/// exec 的 argv，布局由调用方探测后给定。
pub fn build_argv_with_layout(
    bwrap: &Path,
    caller_uid: u32,
    caller_gid: u32,
    p: &ExecParams,
    layout: &HostLayout,
) -> Vec<String> {
    build_argv_full(bwrap, caller_uid, caller_gid, p, net_mode_for_t0(), layout)
}

/// 全参数版本：将来 `session.open` 定了 `net`，也走这里，不再新增分支。
pub fn build_argv_full(
    bwrap: &Path,
    caller_uid: u32,
    caller_gid: u32,
    p: &ExecParams,
    net: NetMode,
    layout: &HostLayout,
) -> Vec<String> {
    build_argv_full_with_etc(bwrap, caller_uid, caller_gid, p, net, layout, &[])
}

/// 同 [`build_argv_full`]，但带上 `/etc` 的逐文件只读覆盖（04 §4.4）。
///
/// 覆盖只影响 bind 顺序，不影响其它任何开关——`/etc` 例外不该让 argv 的其余部分变得不同，
/// 否则"探针与 exec 同一套"（C1）就不成立了。
pub fn build_argv_full_with_etc(
    bwrap: &Path,
    caller_uid: u32,
    caller_gid: u32,
    p: &ExecParams,
    net: NetMode,
    layout: &HostLayout,
    etc_binds: &[(String, String)],
) -> Vec<String> {
    let env = effective_env(p);
    let cwd = effective_cwd(p, env_value(&env, "HOME"));
    let plan = Plan {
        caller: CallerIdentity::new(caller_uid, caller_gid),
        layout,
        net,
        cwd: &cwd,
        env: &env,
        extra_binds: &[],
        etc_binds,
    };
    let mut out = compose(bwrap, &plan);
    out.push("--".to_string());
    out.extend(p.argv.iter().cloned());
    out
}

/// A10 探针的 argv。**必须与 exec 共用 [`compose`]**（04 §4.6.0.1.1 的 C1：
/// 另写一份"看起来差不多"的 bwrap 命令，测的就是另一个沙箱）。
pub fn build_probe_argv(
    bwrap: &Path,
    caller_uid: u32,
    caller_gid: u32,
    spec: &ProbeSpec,
) -> Vec<String> {
    build_probe_argv_with_layout(
        bwrap,
        caller_uid,
        caller_gid,
        spec,
        &HostLayout::ubuntu_default(),
    )
}

/// A10 探针的 argv，布局由调用方给定。
pub fn build_probe_argv_with_layout(
    bwrap: &Path,
    caller_uid: u32,
    caller_gid: u32,
    spec: &ProbeSpec,
    layout: &HostLayout,
) -> Vec<String> {
    let env: Vec<(String, String)> = vec![("PATH".to_string(), DEFAULT_PATH.to_string())];
    let binds = vec![spec.scratch.clone()];
    let probe = UidProbeSpec::from_scratch(&spec.scratch);
    let plan = Plan {
        caller: CallerIdentity::new(caller_uid, caller_gid),
        layout,
        net: net_mode_for_t0(),
        cwd: &spec.cwd,
        env: &env,
        extra_binds: &binds,
        etc_binds: &[],
    };
    let mut out = compose(bwrap, &plan);
    out.push("--".to_string());
    out.push("/bin/sh".to_string());
    out.push("-c".to_string());
    out.push(a10_inner_script(&probe));
    out
}

/// 唯一构造入口：挂载 + 环境 + 工作目录。**不含** `--` 与其后的具体命令。
fn compose(bwrap: &Path, plan: &Plan) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(48);
    // 显式 realpath 过的绝对路径（D28），此后不再查 PATH。
    out.push(bwrap.to_string_lossy().into_owned());

    // 身份不进 argv（D29 路线 B）。这里取用一次，是为了让"拿到了但故意没用"
    // 这件事显式可查——否则下一个人看到签名里有 uid，就会"顺手"加一条 `--uid`。
    let _identity = plan.caller;

    // ---- 1) 生命周期与终端 ----
    // 后端死 → 子进程死，杜绝孤儿（04 §4.1）
    out.push("--die-with-parent".to_string());
    // 阻断 TIOCSTI 注入到父终端（04 §4.1）
    out.push("--new-session".to_string());

    // ---- 2) 命名空间：逐项硬开关，一个 `-try` 都不许出现（D18）----
    out.push("--unshare-user".to_string());
    out.push("--unshare-pid".to_string());
    out.push("--unshare-ipc".to_string());
    out.push("--unshare-uts".to_string());
    out.push("--unshare-cgroup".to_string());
    match plan.net {
        NetMode::Isolated => out.push("--unshare-net".to_string()),
        NetMode::Shared => out.push("--share-net".to_string()),
    }

    // ---- 3) 身份标识与 capability ----
    // 避免 hostname 泄漏宿主名（04 §4.1）
    out.push("--hostname".to_string());
    out.push(SANDBOX_HOSTNAME.to_string());
    // user ns 内也不需要任何 capability（04 §4.1）
    out.push("--cap-drop".to_string());
    out.push("ALL".to_string());

    // ---- 4) 伪文件系统 ----
    // 配合 --unshare-pid 必须重挂 /proc，否则绝大多数工具失败（04 §4.1）
    out.push("--proc".to_string());
    out.push("/proc".to_string());
    // 最小 devtmpfs：null/zero/full/random/urandom/tty；不含 /dev/vsock（A9）
    out.push("--dev".to_string());
    out.push("/dev".to_string());
    // /tmp /run /var/tmp 一律 tmpfs：/run 为 tmpfs 同时是 interop 堵法之一（A3）
    // volatile-ok: 这里是**在沙箱内挂 tmpfs**，不是把我们的状态写进宿主的 /tmp（D35）。
    for dir in ["/tmp", "/run", "/var/tmp"] {
        out.push("--tmpfs".to_string());
        out.push(dir.to_string());
    }

    // ---- 5) 只读挂载 ----
    // 逐目录 bind，**不用** `--ro-bind / /`：后者会把 /mnt/c 一并带进来，
    // 而 ro-bind 不阻断执行（execve 只要读 + 执行位）→ 等于把 Windows 用户态交给沙箱。
    // 这正是 04 §4.1 已否决的方案，也是 D21 的来源。
    push_ro_bind(&mut out, "/usr", "/usr");
    // /usr/lib/wsl 是 WSL 专有库（libcuda / libd3d），挂了会重开 GPU 与 interop 面
    if plan.layout.has_usr_lib_wsl {
        out.push("--tmpfs".to_string());
        out.push("/usr/lib/wsl".to_string());
    }
    push_symlinked_or_bound(&mut out, plan.layout.usr_merge, "/bin", "usr/bin");
    push_symlinked_or_bound(&mut out, plan.layout.usr_merge, "/sbin", "usr/sbin");
    push_symlinked_or_bound(&mut out, plan.layout.usr_merge, "/lib", "usr/lib");
    if plan.layout.has_lib64 {
        push_symlinked_or_bound(&mut out, plan.layout.usr_merge, "/lib64", "usr/lib64");
    }
    if plan.layout.has_lib32 {
        push_symlinked_or_bound(&mut out, plan.layout.usr_merge, "/lib32", "usr/lib32");
    }
    if plan.layout.has_libx32 {
        push_symlinked_or_bound(&mut out, plan.layout.usr_merge, "/libx32", "usr/libx32");
    }
    // passwd / group / nsswitch / resolv.conf 的来源
    push_ro_bind(&mut out, "/etc", "/etc");
    // `/etc` 的三例外（04 §4.4）：**当前关闭**，原因见下。
    //
    // 实测：在 `--ro-bind /etc /etc` 之后再 `--ro-bind <copy> /etc/resolv.conf` 会让
    // bwrap 直接失败 —— `bwrap: Can't create file at /etc/resolv.conf: No such file or directory`，
    // 而且**整个 exec 都跑不起来**（不是 DNS 不通，是沙箱起不来）。
    //
    // 根因（两个叠加）：
    // ① 宿主 `/etc/resolv.conf` 是**符号链接**指向 `/mnt/wsl/resolv.conf`，而 `/mnt` 不挂
    //    → 该路径在沙箱内是**悬空链接**，bwrap 在只读挂载的 /etc 上创建目标时，跟随这个
    //    悬空链接得到 ENOENT；
    // ② `/etc` 本身是只读 bind，不能在其中新建文件。
    //
    // 正确修法不是"再试一次"，而是**把 /etc 变成 tmpfs，逐个只读 bind 需要的文件**
    // （passwd / group / nsswitch.conf / hosts / resolv.conf / ld.so.cache / ssl …）。
    // 那是一次结构性改动，需要单独一段与一次真机验证；在此之前**宁可 DNS 文件悬空，
    // 也不能让沙箱起不来**。
    let _ = plan.etc_binds; // 保留参数与调用链，等 /etc-as-tmpfs 落地后接回来

    // /mnt 完全不挂、/init 不挂：不是"忘了写"，是 04 §4.1 的硬要求。

    // ---- 6) 可写挂载 ----
    push_rw_bind(&mut out, plan.cwd);
    for bind in plan.extra_binds {
        push_rw_bind(&mut out, bind.as_str());
    }

    // ---- 7) 环境：先清空，再逐项白名单 ----
    out.push("--clearenv".to_string());
    let mut path_written = false;
    for (k, v) in plan.env {
        if k.as_str() == "PATH" {
            path_written = true;
        }
        out.push("--setenv".to_string());
        out.push(k.clone());
        out.push(v.clone());
    }
    if !path_written {
        out.push("--setenv".to_string());
        out.push("PATH".to_string());
        out.push(DEFAULT_PATH.to_string());
    }

    // ---- 8) 工作目录 ----
    out.push("--chdir".to_string());
    out.push(plan.cwd.to_string());

    out
}

fn push_ro_bind(out: &mut Vec<String>, src: &str, dst: &str) {
    out.push("--ro-bind".to_string());
    out.push(src.to_string());
    out.push(dst.to_string());
}

fn push_rw_bind(out: &mut Vec<String>, path: &str) {
    // 绝不能 `--bind / /`：那等于把整个宿主根目录可写地交给沙箱，与
    // `--ro-bind / /` 同级危险（后者已由 D40 禁止）。cwd 归一成 `/` 时
    // 只 `--chdir /`，不加可写 bind —— 沙箱里本来就没有 `/` 可写。
    if path.is_empty() || path == "/" {
        return;
    }
    out.push("--bind".to_string());
    out.push(path.to_string());
    out.push(path.to_string());
}

/// usr-merge 发行版用 `--symlink`，否则用 `--ro-bind`（04 §4.1 明确要求区分）。
fn push_symlinked_or_bound(out: &mut Vec<String>, usr_merge: bool, dst: &str, target: &str) {
    if usr_merge {
        out.push("--symlink".to_string());
        out.push(target.to_string());
        out.push(dst.to_string());
    } else {
        push_ro_bind(out, dst, dst);
    }
}

fn env_value<'a>(env: &'a [(String, String)], key: &str) -> Option<&'a str> {
    env.iter()
        .find(|pair| pair.0.as_str() == key)
        .map(|pair| pair.1.as_str())
}
