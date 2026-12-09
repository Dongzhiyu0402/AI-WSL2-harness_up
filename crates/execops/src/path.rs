//! 路径判定：**一件事只在一个地方决定**（04 §5.1 / §5.2）。
//!
//! 本文件是纯函数；allowlist 结构在 [`crate::allow`]，真正的打开在 [`crate::open`]
//! （拆三个文件只为 G03，逻辑边界是清楚的：判定 / 白名单 / 物理打开）。
//!
//! 四条纪律（每条都有对应反例 R1–R11）：
//! 1. **不做字符串前缀判路径**：一律按 `Path::components()` 逐段比较（WB04）。
//! 2. **`..` 不许"越过根再夹回来"**：栈空时遇 `..` 直接拒绝（04 §5.2 阶段一第 3 步）。
//! 3. **deny 优先于 roots**：见 [`crate::allow`]。
//! 4. **词法归一化挡不住符号链接**：判完必须过 [`crate::open::open_ro`] 的物理校验。
//!    只做词法就返回"可以读"，是本文件最容易犯的错。

use std::borrow::Cow;
use std::path::PathBuf;

use proto::{ErrorCode, ErrorData, Reason};

use crate::ErrorResult;

// 判定与白名单是两个文件（G03），但对外仍是"路径这一件事"：
// 调用方只写 `execops::path::AllowList`，不需要知道它住在 allow.rs。
pub use crate::allow::{starts_with_components, AllowList};

/// 平面判定结果（04 §5.1）。
///
/// **只有两个取值**：`Ok` 的判定结果永远是可服务的平面。拒绝不在这里——
/// 拒绝一律走 `Err(PATH_NOT_ALLOWED | BAD_PATH)`，因为一个不可达的
/// `Denied` 变体会诱使调用方写一个永远不执行的分支，然后在真出问题时
/// 以为是那条分支没生效（比没有更糟，团队已就此改判过 04 §2.6）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plane {
    /// 发行版内路径，后端自己处理。可达条件：绝对路径 / `~` 展开 / 相对+cwd，
    /// 且落在 allowlist 内、未被 deny（见 `tests_path.rs` 的
    /// `absolute_path_inside_home_is_distro` 等用例）。
    Distro,
    /// Windows 平面，**交回宿主**——这不是错误，是设计意图。
    /// 可达条件：`<盘符>:\…`，或 `/mnt/<单字母>/…`（见 `drive_letter_is_win32_not_an_error`、
    /// `mnt_drive_is_win32`）。
    Win32,
}

/// 一次判定的完整结论。
#[derive(Debug, Clone)]
pub struct Route {
    pub plane: Plane,
    /// `plane=Distro` 时：归一化后的发行版内绝对路径。
    pub distro_path: Option<PathBuf>,
    /// `plane=Win32` 时：原样交回宿主（大小写保留）。
    pub win32_path: Option<String>,
    /// 命中的最长 allowlist 根。
    pub allowlist_root: Option<PathBuf>,
    /// 是否做过词法归一化。
    pub normalized: bool,
}

/// 词法归一化（04 §5.2 阶段一，纯函数、无 IO、可 fuzz）。
///
/// - 折叠连续 `/`、去掉 `./`；
/// - `..` 弹栈，**栈空时拒绝**（不许越过根再夹回来）；
/// - 保留尾部 `/`（目录语义）；
/// - 不折叠大小写、不做 Unicode NFC/NFD（会改字节、破坏路径）。
pub fn lex_normalize(input: &str) -> Result<String, Reason> {
    if !input.starts_with('/') {
        return Err(Reason::RelativeWithoutCwd);
    }

    let trailing_slash = input.len() > 1 && input.ends_with('/');
    let mut stack: Vec<&str> = Vec::new();

    for seg in input.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if stack.pop().is_none() {
                    // 04 §5.2 第 3 步：越过根就直接拒绝，不许"折回根内"
                    return Err(Reason::OutsideAllowlist);
                }
            }
            other => stack.push(other),
        }
    }

    let mut out = String::from("/");
    out.push_str(&stack.join("/"));
    if trailing_slash && out.len() > 1 {
        out.push('/');
    }
    Ok(out)
}

/// 判定一个路径属于哪个平面，必要时给出归一化后的 distro 路径。
///
/// `bound_distro` 是本后端绑定的发行版名（`\\wsl.localhost\<distro>\…` 要与它比）。
pub fn classify(
    raw: &str,
    cwd: Option<&str>,
    bound_distro: &str,
    allow: &AllowList,
) -> ErrorResult<Route> {
    if raw.contains('\0') {
        return Err(bad_path(Reason::NulByte, "path contains NUL byte"));
    }

    // 扩展长度前缀：两种形态语义**相反**，所以是[`normalize_extended_prefix`]的两个分支，
    // 不是一个函数里的两行。合成一个函数就会像上一版那样把 `\\?\UNC\host` 剥成
    // `host`（UNC 头丢了），然后一路掉进"相对路径"分支报 `relative_without_cwd`。
    let src = normalize_extended_prefix(raw);
    let stripped: &str = &src;

    if stripped.is_empty() {
        // 04 §5.1 #11：空串视为 cwd；cwd 也空 → 拒绝
        return match cwd {
            Some(base) => classify(base, None, bound_distro, allow),
            None => Err(bad_path(Reason::Empty, "empty path with no cwd")),
        };
    }

    // ---- UNC 形态（判定表 #1/#2/#3/#7）----
    if let Some((host, share, rest)) = unc_parts(stripped) {
        let is_wsl_host =
            host.eq_ignore_ascii_case("wsl.localhost") || host.eq_ignore_ascii_case("wsl$");
        if !is_wsl_host {
            return Err(path_not_allowed(
                Reason::UncUnsupported,
                format!("UNC host `{host}` is not a WSL path"),
            ));
        }
        if !share.eq_ignore_ascii_case(bound_distro) {
            return Err(path_not_allowed(
                Reason::OtherDistro,
                format!("distro `{share}` is not the bound distro `{bound_distro}`"),
            ));
        }
        let distro_abs = format!("/{}", rest.replace('\\', "/"));
        return finish_distro(&distro_abs, allow);
    }

    // ---- 盘符（判定表 #6）----
    if is_drive_path(stripped) {
        return Ok(win32(stripped));
    }

    // ---- `/mnt/<盘符>/…`：内容在 Windows 盘上，判定为 win32 ----
    //
    // **这是对 04 §5.1 #8 的一处明确偏差**（原文「以 / 开头 → distro」）：
    // `/mnt/c/...` 的语法在发行版内，内容在 NTFS 上。判成 distro 会让适配器把
    // Windows 文件当发行版文件处理，而 D21 已定 `/mnt` 在沙箱内根本不挂。
    // 已作为契约偏差上报，等架构师追认或驳回。
    if is_mnt_drive_path(stripped) {
        return Ok(win32(stripped));
    }

    // ---- `~`（判定表 #9）----
    let abs = if stripped == "~" {
        allow.home().to_string_lossy().into_owned()
    } else if let Some(rest) = stripped.strip_prefix("~/") {
        allow.home().join(rest).to_string_lossy().into_owned()
    } else if stripped.starts_with('/') {
        stripped.to_string()
    } else {
        // ---- 相对（判定表 #10）----
        let base = match cwd {
            Some(b) if b.starts_with('/') => b,
            _ => {
                return Err(path_not_allowed(
                    Reason::RelativeWithoutCwd,
                    "relative path requires an absolute cwd",
                ))
            }
        };
        format!("{}/{}", base.trim_end_matches('/'), stripped)
    };

    finish_distro(&abs, allow)
}

fn win32(path: &str) -> Route {
    Route {
        plane: Plane::Win32,
        distro_path: None,
        win32_path: Some(path.to_string()),
        allowlist_root: None,
        normalized: false,
    }
}

/// distro 平面收尾：词法归一化 → deny → 最长 root。
fn finish_distro(abs: &str, allow: &AllowList) -> ErrorResult<Route> {
    let lex = lex_normalize(abs).map_err(|r| {
        path_not_allowed(r, format!("path escapes the root while normalizing: {abs}"))
    })?;
    let lex_path = std::path::Path::new(&lex);

    if let Some(deny) = allow.denied(lex_path) {
        // B2：deny 命中必须明确报错，**绝不能**当作文件不存在（04 §4.3）
        return Err(path_not_allowed(
            Reason::PolicyDeny,
            format!("path is denied by policy: {}", deny.display()),
        ));
    }

    let root = allow.longest_root_containing(lex_path).ok_or_else(|| {
        path_not_allowed(
            Reason::OutsideAllowlist,
            format!("path is outside every allowlist root: {lex}"),
        )
    })?;

    Ok(Route {
        plane: Plane::Distro,
        distro_path: Some(PathBuf::from(lex)),
        win32_path: None,
        allowlist_root: Some(root),
        normalized: true,
    })
}

/// 剥 `\\?\`（判定表 #5，扩展长度的盘符形态）。
///
/// 扩展长度前缀（判定表 #4/#5）：两形态动作**相反**，必须分开写——
/// `\\?\UNC\host\share` → `\\host\share`（**还头**：不补回 `\\`，`unc_parts` 就认不出，
/// 会一路掉进"相对路径"分支）；`\\?\C:\proj` → `C:\proj`（**剥头**）。
///
/// 前缀大小写不敏感；用 `eq_ignore_ascii_case` 而非 `to_lowercase()`（后者复制整串，热路径）。
/// 返回 `Cow` 让"可能分配"出现在类型上：只有还头那支分配，其余零成本借用。
fn normalize_extended_prefix(raw: &str) -> Cow<'_, str> {
    const EXT_UNC: &str = r"\\?\UNC\";
    const EXT_PLAIN: &str = r"\\?\";

    if prefix_matches(raw, EXT_UNC) {
        return Cow::Owned(format!(r"\\{}", &raw[EXT_UNC.len()..]));
    }
    if prefix_matches(raw, EXT_PLAIN) {
        return Cow::Borrowed(&raw[EXT_PLAIN.len()..]);
    }
    Cow::Borrowed(raw)
}

/// ASCII 大小写不敏感的前缀匹配（不复制字符串）。
fn prefix_matches(raw: &str, prefix: &str) -> bool {
    raw.get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

/// `\\host\share\rest` → `(host, share, rest)`。不是 UNC 形态返回 `None`。
fn unc_parts(p: &str) -> Option<(&str, &str, &str)> {
    let rest = p.strip_prefix(r"\\")?;
    let mut it = rest.splitn(3, '\\');
    let host = it.next()?;
    let share = it.next()?;
    if host.is_empty() || share.is_empty() {
        return None;
    }
    Some((host, share, it.next().unwrap_or("")))
}

/// `<盘符>:\` 或 `<盘符>:/`（判定表 #6）。
fn is_drive_path(p: &str) -> bool {
    let bytes = p.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

/// `/mnt/<单字母>` 或 `/mnt/<单字母>/…`：Windows 盘在发行版里的挂载点。
///
/// 只认**单字母**：`/mnt/wsl`、`/mnt/wslg` 是 WSL 自己的挂载，不属于 Windows 盘，
/// 它们该走 distro 判定然后因为不在 allowlist 而被拒（`outside_allowlist`）。
fn is_mnt_drive_path(p: &str) -> bool {
    let rest = match p.strip_prefix("/mnt/") {
        Some(r) => r,
        None => return false,
    };
    let mut it = rest.splitn(2, '/');
    match it.next() {
        Some(drive) => drive.len() == 1 && drive.as_bytes()[0].is_ascii_alphabetic(),
        None => false,
    }
}

fn bad_path(reason: Reason, msg: impl Into<String>) -> Box<ErrorData> {
    Box::new(
        ErrorData::new(ErrorCode::BadPath)
            .reason(reason)
            .message(msg.into()),
    )
}

fn path_not_allowed(reason: Reason, msg: impl Into<String>) -> Box<ErrorData> {
    Box::new(
        ErrorData::new(ErrorCode::PathNotAllowed)
            .reason(reason)
            .message(msg.into()),
    )
}

#[cfg(test)]
#[path = "tests_path.rs"]
mod tests;
