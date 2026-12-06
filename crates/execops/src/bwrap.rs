//! bwrap 的解析与版本校验（D28 / 04 §4.7 F1）。
//!
//! **三级，只在启动时解析一次，`realpath` 钉死，此后不查 PATH。**
//! 每次查 PATH 是经典的劫持面：攻击者往 PATH 前面放个假 `bwrap`，就能截获我们所有的
//! spawn 参数（**包括项目路径**）。钉死之后运行期的 PATH 变化不再影响我们。
//!
//! 三级顺序（D28）：
//! 1. 配置项（`--bwrap <path>` 或环境变量 `WSLBRIDGE_BWRAP`）→ `resolved_by = "config"`
//! 2. `/usr/lib/wslbridge/bwrap`（D25 的私有副本，优先于 PATH）→ `"distro-default"`
//! 3. PATH 里第一个可执行的 `bwrap` → `"path"`
//!
//! 三条"不许"：
//! - **配置项给了但不可以用，不许悄悄回落**到下一级（04 §4.3：禁止兜底默认值）。
//!   否则用户以为自己指定了 bwrap，实际跑的是另一个。
//! - **PATH 里找到但不可执行，不许继续往后找**。往前放一个坏的再把好的放后面，
//!   是让"我们到底用了哪个 bwrap"变得不可推理的经典手法。
//! - **PATH 里的空项（`::`）跳过**。POSIX 里空项表示"当前目录"，那等于把
//!   `$PWD/bwrap` 加进搜索路径。

use std::path::{Path, PathBuf};

use proto::{ErrorCode, ErrorData, Reason};

/// PATH 里查找的文件名。
pub const BWRAP_NAME: &str = "bwrap";

/// D25 的私有副本位置（第 2 级）。
pub const PRIVATE_BWRAP_PATH: &str = "/usr/lib/wslbridge/bwrap";

/// 配置项的环境变量名（第 1 级）。
///
/// 注意：D28 原文写作 `WSBRIDGE_BWRAP`（少一个 L）。这里取 `WSLBRIDGE_BWRAP`，
/// 因为项目名是 wslbridge；**已作为契约偏差上报**，若架构师确认要保留旧拼写，
/// 只需在这里加一个别名，不要在别处再硬编码一次。
pub const CONFIG_ENV: &str = "WSLBRIDGE_BWRAP";

/// 已验证的最低版本。
///
/// 不是猜的：`evidence/M0/env.json` 实测 `bubblewrap 0.9.0`，且 D24 已定
/// 「**仅 Ubuntu-24.04 已验证**」。更低版本没有验证过，按 `version_too_old` 拒掉
/// 比"试试看"便宜——沙箱参数表是逐项硬开关，老版本的选项集不同会直接失败。
pub const MIN_BWRAP_VERSION: (u32, u32, u32) = (0, 9, 0);

/// 命中哪一级（`hello.sandbox.bwrap.resolved_by` 原样报出去，只允许这三个值）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedBy {
    Config,
    DistroDefault,
    Path,
}

impl ResolvedBy {
    pub fn as_str(self) -> &'static str {
        match self {
            ResolvedBy::Config => "config",
            ResolvedBy::DistroDefault => "distro-default",
            ResolvedBy::Path => "path",
        }
    }
}

/// 解析结果（还没做版本校验）。
#[derive(Debug, Clone)]
pub struct ResolvedBwrap {
    pub path: PathBuf,
    pub resolved_by: ResolvedBy,
    /// 是否 setuid 位。决定 bwrap 走哪条映射路径（非 setuid → 单映射，不需要 `newuidmap`）。
    pub setuid: bool,
}

/// 钉死后的 bwrap。此后所有 spawn 都用 `path`，不再看 PATH。
#[derive(Debug, Clone)]
pub struct PinnedBwrap {
    pub path: PathBuf,
    pub resolved_by: ResolvedBy,
    pub version: String,
    pub setuid: bool,
}

impl PinnedBwrap {
    pub fn resolved_by_str(&self) -> &'static str {
        self.resolved_by.as_str()
    }
}

/// 三级解析（不 spawn、不校验版本——版本校验要 spawn，见 [`verify_version`]）。
///
/// `config_path` 来自 CLI `--bwrap`，优先于环境变量；两者都没有才进第 2 级。
pub fn resolve_bwrap(config_path: Option<&Path>) -> Result<ResolvedBwrap, ErrorData> {
    // ---- 第 1 级：配置项 ----
    if let Some(p) = config_path {
        return pinned_from(p, ResolvedBy::Config);
    }
    if let Some(raw) = std::env::var_os(CONFIG_ENV) {
        let p = PathBuf::from(raw);
        return pinned_from(&p, ResolvedBy::Config);
    }

    // ---- 第 2 级：私有副本 ----
    let private = Path::new(PRIVATE_BWRAP_PATH);
    if private.exists() {
        return pinned_from(private, ResolvedBy::DistroDefault);
    }

    // ---- 第 3 级：PATH ----
    let path_var = std::env::var_os("PATH").unwrap_or_default();
    for dir in std::env::split_paths(&path_var) {
        if dir.as_os_str().is_empty() {
            // POSIX：空项 = 当前目录。跳过，否则等于把 $PWD/bwrap 放进搜索路径。
            continue;
        }
        let candidate = dir.join(BWRAP_NAME);
        if candidate.exists() {
            // 找到就先判它：不可执行就报错，**不继续往后找**
            return pinned_from(&candidate, ResolvedBy::Path);
        }
    }

    Err(ErrorData::new(ErrorCode::BwrapMissing)
        .reason(Reason::NotFound)
        .message(format!(
            "bwrap not found in config (`{CONFIG_ENV}` / --bwrap), `{PRIVATE_BWRAP_PATH}`, or PATH"
        ))
        .hint("apt install bubblewrap；或显式指定 --bwrap <path>"))
}

/// 校验候选路径：realpath 钉死 + 必须是普通文件 + 必须可执行。
fn pinned_from(candidate: &Path, resolved_by: ResolvedBy) -> Result<ResolvedBwrap, ErrorData> {
    let real = std::fs::canonicalize(candidate).map_err(|_| {
        ErrorData::new(ErrorCode::BwrapMissing)
            .reason(Reason::NotFound)
            .message(format!("bwrap path does not resolve: {}", candidate.display()))
    })?;

    let meta = std::fs::metadata(&real).map_err(|_| {
        ErrorData::new(ErrorCode::BwrapMissing)
            .reason(Reason::NotFound)
            .message(format!("bwrap path is not readable: {}", real.display()))
    })?;

    if !meta.is_file() {
        return Err(ErrorData::new(ErrorCode::BwrapMissing)
            .reason(Reason::NotExecutable)
            .message(format!("bwrap path is not a regular file: {}", real.display())));
    }

    let mode = std::os::unix::fs::PermissionsExt::mode(&meta.permissions());
    if mode & 0o111 == 0 {
        return Err(ErrorData::new(ErrorCode::BwrapMissing)
            .reason(Reason::NotExecutable)
            .message(format!("bwrap is not executable (mode {:o}): {}", mode & 0o777, real.display())));
    }

    Ok(ResolvedBwrap {
        path: real,
        resolved_by,
        setuid: mode & 0o4000 != 0,
    })
}

/// 版本校验：`bwrap --version` 必须退出 0 且能解析出版本号，且不低于
/// [`MIN_BWRAP_VERSION`]（04 §4.7 F1 的第 3b/3c 步）。
///
/// 这一步**必须 spawn**，所以它在 `execops` 而不是 `sandbox`——`sandbox` 一旦能 spawn，
/// "它只造 argv"这条约束就只能靠人记得了。
pub fn verify_version(resolved: &ResolvedBwrap) -> Result<PinnedBwrap, ErrorData> {
    let argv = vec![
        resolved.path.to_string_lossy().into_owned(),
        "--version".to_string(),
    ];

    // 版本检查也用同一条 spawn 通道（带超时、带进程组回收），不另写一份。
    let outcome = crate::spawn::run(
        &argv,
        None,
        std::time::Duration::from_secs(5),
        proto::MAX_INLINE_BYTES,
    )
    .map_err(|e| {
        ErrorData::new(ErrorCode::BwrapMissing)
            .reason(Reason::VersionCheckFailed)
            .message(format!("spawning `bwrap --version` failed: {e}"))
    })?;

    if outcome.timed_out {
        return Err(ErrorData::new(ErrorCode::BwrapMissing)
            .reason(Reason::VersionCheckFailed)
            .message("`bwrap --version` timed out after 5s"));
    }

    if outcome.exit_code != Some(0) {
        return Err(ErrorData::new(ErrorCode::BwrapMissing)
            .reason(Reason::VersionCheckFailed)
            .message(format!(
                "`bwrap --version` exited {:?} (a fake or broken bwrap reports this way, not as userns failure)",
                outcome.exit_code
            )));
    }

    let text = String::from_utf8_lossy(&outcome.stdout);
    let parsed = parse_version(&text).ok_or_else(|| {
        ErrorData::new(ErrorCode::BwrapMissing)
            .reason(Reason::VersionCheckFailed)
            .message(format!("cannot parse bwrap version from {:?}", text.trim()))
    })?;

    if parsed < MIN_BWRAP_VERSION {
        return Err(ErrorData::new(ErrorCode::BwrapMissing)
            .reason(Reason::VersionTooOld)
            .message(format!(
                "bwrap {} is older than the verified minimum {}",
                fmt_version(parsed),
                fmt_version(MIN_BWRAP_VERSION)
            )));
    }

    Ok(PinnedBwrap {
        path: resolved.path.clone(),
        resolved_by: resolved.resolved_by,
        version: format!("bubblewrap {}", fmt_version(parsed)),
        setuid: resolved.setuid,
    })
}

/// 从 `bubblewrap 0.9.0` 这样的输出里取出 `(0, 9, 0)`。
///
/// 找第一个形如 `数字.数字[.数字]` 的 token，不假设前缀一定叫 bubblewrap
/// （不同打包方式会带发行版后缀，例如 `0.9.0-1ubuntu1`）。
pub fn parse_version(text: &str) -> Option<(u32, u32, u32)> {
    for token in text.split(|c: char| c.is_whitespace() || c == ',' || c == ';') {
        let trimmed = token.trim_start_matches('v');
        let core = trimmed.split('-').next().unwrap_or(trimmed);
        let mut parts = core.split('.');
        // 非数字 token 要 `continue` 到下一个，**不能** `?`：
        // 输出是 `bubblewrap 0.9.0`，第一个 token 就是单词，`?` 会让整条解析直接失败。
        let major = match parts.next().and_then(|p| p.parse::<u32>().ok()) {
            Some(v) => v,
            None => continue,
        };
        let minor = match parts.next().and_then(|p| p.parse::<u32>().ok()) {
            Some(v) => v,
            None => continue,
        };
        let patch = parts.next().and_then(|p| p.parse::<u32>().ok()).unwrap_or(0);
        return Some((major, minor, patch));
    }
    None
}

fn fmt_version(v: (u32, u32, u32)) -> String {
    format!("{}.{}.{}", v.0, v.1, v.2)
}

#[cfg(test)]
#[path = "tests_bwrap.rs"]
mod tests;
