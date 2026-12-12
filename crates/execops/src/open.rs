//! 安全只读打开：**`openat2(RESOLVE_NO_SYMLINKS)` 优先，降级到 `O_NOFOLLOW` + 逐段 lstat**。
//!
//! 为什么必须有这一层：词法归一化挡不住符号链接。`/home/u/proj/link -> /etc` 在词法上
//! 完全合法，只有当内核在**打开的那一次**拒绝跟随，才真的安全（04 §5.2 阶段二）。
//!
//! 两条路径的差别必须说清：
//! - `openat2` + `RESOLVE_NO_SYMLINKS`：检查与打开是**同一个 syscall**，无 TOCTOU 窗口；
//! - 降级路径（逐段 `lstat` + `O_NOFOLLOW`）：`lstat` 与 `open` 之间**存在窗口**，
//!   并发情况下可以把某个中间目录换成符号链接。所以降级时要在 `hello.capabilities`
//!   （不是 `capabilities` 里的 op，而是 `openat2` 支持标记）里声明能力缺失——
//!   **不许把两条路径说成一样强**。

use std::ffi::CString;
use std::fs::File;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::FromRawFd;
use std::path::{Path, PathBuf};

use proto::{ErrorCode, ErrorData, Reason};

use crate::path::{starts_with_components, AllowList};
use crate::ErrorResult;

/// `RESOLVE_NO_SYMLINKS`（linux/openat2.h）。
const RESOLVE_NO_SYMLINKS: u64 = 0x04;

/// `struct open_how`（linux/openat2.h）：三个 u64，顺序固定。
#[repr(C)]
struct OpenHow {
    flags: u64,
    mode: u64,
    resolve: u64,
}

/// 打开成功的结果。
///
/// `Debug` 不是装饰：测试用 `Result::expect_err` 断言失败路径，而它要求 `Ok` 的类型实现 `Debug`。
/// 顺带也让上层日志能打印"打开了哪个文件"，不必再自己拼字符串。
#[derive(Debug)]
pub struct OpenedRead {
    pub file: File,
    /// 实际打开的路径（与输入相同；保留字段是为了日志与错误归因）。
    pub path: PathBuf,
}

/// etag 的**唯一**格式：`<size>:<mtime_ns>:<inode>`。
///
/// `fs.read` 与 `fs.write` 共用这一份——两处各写一遍，迟早在某次改动里只剩一处被更新，
/// 症状是"读到的 etag 写回去永远 mismatch"，而两边代码看起来都对。
pub fn etag_of(meta: &std::fs::Metadata) -> String {
    let ns = std::os::unix::fs::MetadataExt::mtime(meta) * 1_000_000_000
        + std::os::unix::fs::MetadataExt::mtime_nsec(meta);
    format!("{}:{}:{}", meta.len(), ns, std::os::unix::fs::MetadataExt::ino(meta))
}

/// 只读打开一个**必须已在 allowlist 内**的普通文件。
///
/// 顺序不能变：先 allowlist 再打开。反过来的话，一次越权路径的 `open` 已经发生了，
/// 我们只是事后才发现——那时文件描述符已经在手里。
pub fn open_ro(allow: &AllowList, path: &Path) -> ErrorResult<OpenedRead> {
    if let Some(deny) = allow.denied(path) {
        return Err(path_not_allowed(
            Reason::PolicyDeny,
            format!("path is denied by policy: {}", deny.display()),
        ));
    }
    if allow.longest_root_containing(path).is_none() {
        return Err(path_not_allowed(
            Reason::OutsideAllowlist,
            format!("path is outside every allowlist root: {}", path.display()),
        ));
    }

    let file = match openat2_no_symlinks(path)? {
        Some(file) => file,
        None => open_nofollow_fallback(path)?,
    };

    let meta = file.metadata().map_err(|e| {
        io_error(Reason::NotRegular, format!("cannot stat opened file: {e}"))
    })?;
    if !meta.is_file() {
        // 目录/设备/管道都不给 `fs.read` 用
        return Err(io_error(
            Reason::NotRegular,
            format!("not a regular file: {}", path.display()),
        ));
    }

    Ok(OpenedRead {
        file,
        path: path.to_path_buf(),
    })
}

/// `openat2(AT_FDCWD, path, O_RDONLY|O_CLOEXEC, RESOLVE_NO_SYMLINKS)`。
///
/// 返回 `Ok(None)` 表示**内核不支持**（ENOSYS/EINVAL/EPERM），由调用方降级；
/// 其他错误原样上报，其中 `ELOOP` 映射成 `symlink_escape`。
fn openat2_no_symlinks(path: &Path) -> ErrorResult<Option<File>> {
    let c_path = match CString::new(path.as_os_str().to_string_lossy().as_bytes()) {
        Ok(c) => c,
        Err(_) => {
            return Err(ErrorData::new(ErrorCode::BadPath)
                .reason(Reason::NulByte)
                .message("path contains NUL byte")
                .into())
        }
    };

    let how = OpenHow {
        flags: (libc::O_RDONLY | libc::O_CLOEXEC) as u64,
        mode: 0,
        resolve: RESOLVE_NO_SYMLINKS,
    };

    // SAFETY: 四个参数的类型与顺序按 openat2(2) 传；how 在调用期间一直有效；
    // 返回 fd >= 0 时所有权立刻交给 File，不会二次关闭。
    let rc = unsafe {
        libc::syscall(
            libc::SYS_openat2,
            libc::AT_FDCWD,
            c_path.as_ptr() as usize,
            &how as *const OpenHow as usize,
            std::mem::size_of::<OpenHow>(),
        )
    };

    if rc >= 0 {
        return Ok(Some(unsafe { File::from_raw_fd(rc as i32) }));
    }

    let err = std::io::Error::last_os_error();
    match err.raw_os_error() {
        Some(libc::ENOSYS) | Some(libc::EINVAL) | Some(libc::EPERM) => Ok(None),
        Some(libc::ELOOP) => Err(path_not_allowed(
            Reason::SymlinkEscape,
            "a symlink was encountered while resolving (openat2 RESOLVE_NO_SYMLINKS)",
        )),
        _ => Err(map_open_error(&err, path)),
    }
}

/// 降级路径：逐段 `lstat` 拒符号链接，最后 `O_NOFOLLOW` 兜底。
///
/// 这里**有 TOCTOU 窗口**（lstat 与 open 之间），所以它只是降级方案，见文件头说明。
fn open_nofollow_fallback(path: &Path) -> ErrorResult<File> {
    if has_symlink_component(path)
        .map_err(|e| io_error(Reason::NotRegular, format!("cannot inspect path: {e}")))?
    {
        return Err(path_not_allowed(
            Reason::SymlinkEscape,
            "a path component is a symlink (O_NOFOLLOW fallback)",
        ));
    }

    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
        .map_err(|e| match e.raw_os_error() {
            Some(libc::ELOOP) => path_not_allowed(
                Reason::SymlinkEscape,
                "final component is a symlink (O_NOFOLLOW)",
            ),
            _ => map_open_error(&e, path),
        })
}

/// 从根开始逐段 `symlink_metadata`，任一段是符号链接就返回 `true`。
fn has_symlink_component(path: &Path) -> std::io::Result<bool> {
    let mut cursor = PathBuf::new();
    for comp in path.components() {
        cursor.push(comp);
        match std::fs::symlink_metadata(&cursor) {
            Ok(meta) if meta.file_type().is_symlink() => return Ok(true),
            Ok(_) => {}
            // 后面的段不存在：交给 open 去报 ENOENT，这里不制造第二种真相
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e),
        }
    }
    Ok(false)
}

fn map_open_error(err: &std::io::Error, path: &Path) -> Box<ErrorData> {
    // 只有"目标不是普通文件"有专门的 reason；其余（ENOENT/ENOTDIR/EACCES…）
    // 保留 `IO_ERROR` + 把 errno 名字放进 message —— errno 名比三段式码名更好搜。
    let mut e = ErrorData::new(ErrorCode::IoError)
        .message(format!("cannot open {}: {err}", path.display()));
    if err.raw_os_error() == Some(libc::EISDIR) {
        e = e.reason(Reason::NotRegular);
    }
    Box::new(e)
}

/// 也用于「是不是在 allowlist 内」的断言式复用（避免调用点各写一遍）。
pub fn is_inside(allow: &AllowList, path: &Path) -> bool {
    allow
        .roots()
        .iter()
        .any(|root| starts_with_components(path, root))
}

/// 目录用：只做"allowlist + 无符号链接"校验，不做打开。
///
/// `fs.list` 用 `read_dir` 遍历（拿不到可用的 dir fd 语义），所以这里无法用
/// `openat2` 把"校验"与"遍历"合成一次 syscall，**存在 TOCTOU 窗口**。
/// 这个窗口与降级路径同级，已在 `hello` 的能力声明里体现。
pub fn verify_no_symlink_chain(allow: &AllowList, path: &Path) -> ErrorResult<()> {
    if let Some(deny) = allow.denied(path) {
        return Err(path_not_allowed(
            Reason::PolicyDeny,
            format!("path is denied by policy: {}", deny.display()),
        ));
    }
    if allow.longest_root_containing(path).is_none() {
        return Err(path_not_allowed(
            Reason::OutsideAllowlist,
            format!("path is outside every allowlist root: {}", path.display()),
        ));
    }
    if has_symlink_component(path)
        .map_err(|e| io_error(Reason::NotRegular, format!("cannot inspect path: {e}")))?
    {
        return Err(path_not_allowed(
            Reason::SymlinkEscape,
            "a path component is a symlink; fs.list never follows symlinks",
        ));
    }
    Ok(())
}

fn path_not_allowed(reason: Reason, msg: impl Into<String>) -> Box<ErrorData> {
    Box::new(
        ErrorData::new(ErrorCode::PathNotAllowed)
            .reason(reason)
            .message(msg.into()),
    )
}

fn io_error(reason: Reason, msg: impl Into<String>) -> Box<ErrorData> {
    Box::new(
        ErrorData::new(ErrorCode::IoError)
            .reason(reason)
            .message(msg.into()),
    )
}

#[cfg(test)]
#[path = "tests_open.rs"]
mod tests;
