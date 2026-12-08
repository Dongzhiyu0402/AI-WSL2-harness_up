//! 状态目录（D35：**`/tmp` 不可作为跨调用状态**）。
//!
//! 真机实测的原因：WSL 在两次 `wsl.exe` 调用之间会终止发行版，systemd 下 `/tmp` 是
//! tmpfs。夹具在第一次调用建好后（`linux_files=2010`）于第二次调用即消失。
//! 所以状态只能放 `$XDG_STATE_HOME` 或 `$HOME/.cache`，而且**这条要由代码拒绝**，
//! 不能只写在文档里——文档不会拦住一次 `XDG_STATE_HOME=/tmp/x`。
//!
//! 目录一律 `0700` 创建：里面将来要放 spill 文件，同机其他用户不该读得到。

use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

/// 易失文件系统前缀。`Path::starts_with` 按**路径分量**比较，
/// 所以 `/runsomething` 不会被 `/run` 误命中。
const VOLATILE_PREFIXES: &[&str] = &["/tmp", "/var/tmp", "/run", "/dev/shm"];

#[derive(Debug)]
pub enum StatePathError {
    /// 既没有 `XDG_STATE_HOME` 也没有 `HOME`。
    NoHome,
    /// 目标落在易失文件系统上（D35）。
    Volatile(PathBuf),
    /// session id 形状不合法（不许带路径分隔符，否则能穿出 scratch 根）。
    InvalidId(String),
    Io(io::Error),
}

impl std::fmt::Display for StatePathError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StatePathError::NoHome => write!(
                f,
                "neither XDG_STATE_HOME nor HOME is set; cannot place state directory"
            ),
            StatePathError::Volatile(p) => write!(
                f,
                "state directory {} is on a volatile filesystem; WSL terminates the distro between \
                 wsl.exe calls, so this state would disappear (D35). Use $XDG_STATE_HOME or $HOME/.cache",
                p.display()
            ),
            StatePathError::InvalidId(id) => write!(f, "invalid session id: {id:?}"),
            StatePathError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl From<io::Error> for StatePathError {
    fn from(e: io::Error) -> Self {
        StatePathError::Io(e)
    }
}

/// 解析并创建状态根目录。
///
/// 顺序：`$XDG_STATE_HOME/wslbridge` → `$HOME/.cache/wslbridge`。
/// `XDG_STATE_HOME` 是相对路径时按 XDG 规范忽略（回落到 HOME），**这不是静默兜底**：
/// XDG 明确写了非绝对路径应当被忽略。
pub fn state_root() -> Result<PathBuf, StatePathError> {
    let root = match std::env::var_os("XDG_STATE_HOME") {
        Some(raw) if !raw.is_empty() => {
            let base = PathBuf::from(raw);
            if base.is_absolute() {
                base.join("wslbridge")
            } else {
                home_based_root()?
            }
        }
        _ => home_based_root()?,
    };

    reject_volatile(&root)?;
    ensure_dir(&root)?;
    Ok(root)
}

fn home_based_root() -> Result<PathBuf, StatePathError> {
    match std::env::var_os("HOME") {
        Some(home) if !home.is_empty() => Ok(PathBuf::from(home).join(".cache").join("wslbridge")),
        _ => Err(StatePathError::NoHome),
    }
}

fn reject_volatile(path: &Path) -> Result<(), StatePathError> {
    // volatile-ok: 这一段是**拒绝**易失路径的判定，不是把状态写进 /tmp。
    // 门禁 W07 / WB29 要求任何 `/tmp` 出现都必须带这个标记。
    for prefix in VOLATILE_PREFIXES.iter().copied() {
        if path.starts_with(prefix) {
            return Err(StatePathError::Volatile(path.to_path_buf()));
        }
    }
    Ok(())
}

/// 创建目录（含父级），权限 `0700`。
pub fn ensure_dir(path: &Path) -> Result<(), StatePathError> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    builder.mode(0o700);
    builder.create(path)?;
    Ok(())
}

/// 本会话的 scratch 目录：`<state_root>/scratch/<session_id>`。
///
/// 它是 spill 与 `stdin` 中转的唯一合法通道（04 §4.1 要求 `--bind <scratch> <scratch>`），
/// 会话结束即失效。
pub fn scratch_dir(state_root: &Path, session_id: &str) -> Result<PathBuf, StatePathError> {
    validate_id(session_id)?;
    let dir = state_root.join("scratch").join(session_id);
    ensure_dir(&dir)?;
    Ok(dir)
}

fn validate_id(session_id: &str) -> Result<(), StatePathError> {
    let bad = session_id.is_empty()
        || session_id.contains('/')
        || session_id.contains('\\')
        || session_id.contains("..")
        || session_id.chars().any(|c| c == '\0');
    if bad {
        return Err(StatePathError::InvalidId(session_id.to_string()));
    }
    Ok(())
}

/// 生成一个会话 id（T0 不引入 uuid 依赖：pid + 单调纳秒足够唯一）。
pub fn new_session_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("s-{:x}-{:x}", std::process::id(), nanos)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volatile_prefixes_are_rejected() {
        // D35 的原样场景：把状态放 /tmp 的第二次 wsl.exe 调用会发现它没了
        // volatile-ok: 这些字面量是**被拒的输入**，不是被使用的路径。
        for p in [
            "/tmp/x",
            "/var/tmp/wslbridge",
            "/run/user/1000/w",
            "/dev/shm/s",
        ] {
            let err = reject_volatile(Path::new(p)).expect_err("必须拒绝易失路径");
            assert!(matches!(err, StatePathError::Volatile(_)), "{p}");
        }
    }

    #[test]
    fn home_cache_is_accepted() {
        reject_volatile(Path::new("/home/u/.cache/wslbridge")).expect("正常路径必须通过");
    }

    #[test]
    fn similar_prefix_is_not_a_false_positive() {
        // /runsomething 不是 /run 之下的路径；按分量比较才不会误杀
        reject_volatile(Path::new("/runsomething/wslbridge")).expect("按路径分量比较");
    }

    #[test]
    fn session_ids_cannot_escape_the_scratch_root() {
        for bad in ["", "../x", "a/b", "a\\b", "s-1/../../etc"] {
            assert!(
                validate_id(bad).is_err(),
                "{bad:?} 必须被拒（否则能穿出 scratch 根）"
            );
        }
        validate_id("s-1a2b-3c4d").expect("正常 id 必须通过");
    }

    #[test]
    fn generated_ids_are_valid() {
        let id = new_session_id();
        validate_id(&id).expect("自己生成的 id 必须合法");
        assert!(id.starts_with("s-"));
    }
}
