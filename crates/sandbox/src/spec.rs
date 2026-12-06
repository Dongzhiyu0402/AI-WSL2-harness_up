//! argv 构造的输入类型与常量。
//!
//! 这里只放**数据**：没有函数会去读环境变量、stat 文件或 spawn 进程。
//! 宿主侧的实际情况由 `execops` 探测后填成 [`HostLayout`] 传进来。

use proto::ops::NetMode;
use proto::ExecParams;

/// 调用者身份。**不进 argv**（D29 路线 B），只作为 A10 断言与审计的同源依据。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallerIdentity {
    pub uid: u32,
    pub gid: u32,
}

impl CallerIdentity {
    pub fn new(uid: u32, gid: u32) -> Self {
        Self { uid, gid }
    }
}

/// 沙箱内固定的 hostname（04 §4.1：避免 hostname 泄漏宿主名）。
pub const SANDBOX_HOSTNAME: &str = "wslbridge";

/// 允许从宿主透传进沙箱的环境变量白名单（04 §4.6 通道 1 / M3 层）。
///
/// `--clearenv` 之后**只**设这些键，且值必须来自白名单来源。
/// `WSL_INTEROP` / `WSLENV` 永远不在此列，且调用方给它们要**拒绝**（不是静默忽略）。
pub const PASS_THROUGH_ENV_KEYS: &[&str] = &[
    "PATH", "HOME", "TERM", "LANG", "LANGUAGE", "LC_ALL", "LC_CTYPE", "TZ", "USER", "LOGNAME",
    "SHELL",
];

/// 调用方**永远不许**注入的两个变量（04 §2.2）。静默忽略会被误判成"设了就该生效"。
pub const FORBIDDEN_ENV_KEYS: &[&str] = &["WSL_INTEROP", "WSLENV"];

/// 调用方没给 `PATH` 时的兜底值。是**常量**不是探测：`--clearenv` 之后没有 PATH
/// 会让每条命令都以"找不到命令"失败，而那条错误信息归因不到我们没设 PATH。
pub const DEFAULT_PATH: &str = "/usr/local/bin:/usr/bin:/bin";

/// 宿主目录布局。决定 `--symlink usr/bin /bin` 还是 `--ro-bind /bin /bin`。
///
/// **为什么是输入而不是探测**：探测要 `stat`，而 `stat` 是 IO；一旦本 crate 做 IO，
/// 就再也无法用"纯函数快照"锁住 argv（08 §2 的 R-3 理由）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostLayout {
    /// `usr-merge` 发行版（Ubuntu 24.04 是）：`/bin` 是 `usr/bin` 的符号链接。
    pub usr_merge: bool,
    pub has_lib64: bool,
    pub has_lib32: bool,
    pub has_libx32: bool,
    /// 宿主是否存在 `/usr/lib/wsl`（WSL 专有库目录，必须掩掉，04 §4.1）。
    pub has_usr_lib_wsl: bool,
}

impl HostLayout {
    /// Ubuntu 24.04 的固定布局。
    ///
    /// D24 已定「**仅 Ubuntu-24.04 已验证**，禁止写支持主流发行版」，所以默认值就是
    /// 唯一被验证过的那一个；别的发行版由 `execops` 探测后传 [`Self`] 进来。
    /// 猜错布局的后果是 bwrap 起来就失败 → fail-closed，不会静默跑错。
    pub fn ubuntu_default() -> Self {
        Self {
            usr_merge: true,
            has_lib64: true,
            has_lib32: false,
            has_libx32: false,
            has_usr_lib_wsl: true,
        }
    }
}

/// A10 探针要用的沙箱内参数（04 §4.6.0）。
///
/// 与 exec 走同一个 `argv` 构造入口（C1），只多一条 `--bind <scratch> <scratch>`：
/// 断言要把 `id -u` 和一个空文件写到宿主可读的位置，没有这条 bind 就写不出来。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeSpec {
    /// 探针的工作目录（沙箱内可见的绝对路径）。
    pub cwd: String,
    /// 宿主与沙箱都可见的中转目录（`$XDG_STATE_HOME/wslbridge/scratch/<id>`）。
    pub scratch: String,
}

/// 把 `ExecParams` 归一成 argv 构造需要的最小信息。
///
/// 只做**形状转换**，不做校验：校验在 `wslbridge` 的分发层做（越界要报
/// `PAYLOAD_TOO_LARGE` + `reason`，那是协议行为，不是 argv 构造的事）。
pub fn effective_env(p: &ExecParams) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut has_path = false;

    if let Some(list) = p.env.as_ref() {
        for (k, v) in list {
            if k.as_str() == "PATH" {
                has_path = true;
            }
            out.push((k.clone(), v.clone()));
        }
    }

    if !has_path {
        out.insert(0, ("PATH".to_string(), DEFAULT_PATH.to_string()));
    }

    out
}

/// `ExecParams` 的 cwd 归一化：缺省用调用方已准备好的 HOME 值，仍缺则 `/`。
///
/// 注意本函数**不读** `$HOME`（那是 IO）：宿主 HOME 由 `execops`/bin 填进 `env` 后传进来。
pub fn effective_cwd(p: &ExecParams, fallback_home: Option<&str>) -> String {
    if let Some(cwd) = p.cwd.as_deref() {
        if !cwd.is_empty() {
            return cwd.to_string();
        }
    }
    match fallback_home {
        Some(h) if !h.is_empty() => h.to_string(),
        _ => "/".to_string(),
    }
}

/// 网络模式：T0 没有 `session.open`，恒为 `isolated`（04 §4.2 的默认值）。
///
/// 单独成函数是为了让"默认值从哪里来"只有一个答案；将来 `session.open` 落地时
/// 只改这里，不改 `argv` 构造。
pub fn net_mode_for_t0() -> NetMode {
    NetMode::Isolated
}
