//! `fs.read` / `fs.list`（04 §2.3 / §2.5）。
//!
//! **`fs.*` 不经 bwrap**：它由后端进程以自己的身份直接执行，隔离完全靠
//! policy allowlist + `O_NOFOLLOW`/`openat2`（04 §5.2 的"关键架构事实"）。
//! 因此这里每一处都要自己把关，不能指望沙箱兜底。
//!
//! `fs.write` 不在本段范围（需要 temp + rename + expect_etag，单独一段做）。

use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use serde_json::Value;

use execops::b64;
use execops::open::{open_ro, verify_no_symlink_chain};
use execops::path::{classify, Plane};
use proto::ops::fs_list::{HARD_MAX_ENTRIES, SUPPORTED_MAX_DEPTH};
use proto::{
    ErrorCode, ErrorData, FsEntry, FsListParams, FsListResult, FsReadParams, FsReadResult, Reason,
    MAX_CHUNK_BYTES,
};

use crate::app::App;

pub fn read(app: &App, params: &Value) -> Result<Value, Box<ErrorData>> {
    let p: FsReadParams = serde_json::from_value(params.clone())
        .map_err(|e| invalid(format!("fs.read params: {e}")))?;

    // 单次不超过 8 MiB（04 §2.3）：超了要求分片，不许一帧塞爆内存
    if p.length == 0 || p.length > MAX_CHUNK_BYTES as u64 {
        return Err(too_large(format!(
            "length must be in [1, {MAX_CHUNK_BYTES}], got {}",
            p.length
        )));
    }
    if !matches!(p.encoding.as_str(), "auto" | "utf8" | "base64") {
        return Err(invalid(format!(
            "encoding must be auto|utf8|base64, got {}",
            p.encoding
        )));
    }

    let path = distro_path(app, &p.path, p.cwd.as_deref())?;
    let opened = open_ro(&app.allow, &path)?;
    let mut file = opened.file;
    let meta = file
        .metadata()
        .map_err(|e| io_error(format!("cannot stat {}: {e}", path.display())))?;

    let size = meta.len();
    let mtime_ns = meta.mtime() * 1_000_000_000 + meta.mtime_nsec();
    let etag = format!("{}:{}:{}", size, mtime_ns, meta.ino());
    let mode = meta.permissions().mode() & 0o7777;

    // ETag 命中：只回 etag，不下发 data（省一次 8 MiB 传输）
    if p.if_none_match.as_deref() == Some(etag.as_str()) {
        return serialize(FsReadResult {
            data: None,
            encoding: "utf8".to_string(),
            bytes: 0,
            size,
            eof: true,
            etag,
            mode,
            mtime_ns,
            unchanged: true,
        });
    }

    let want = size
        .saturating_sub(p.offset)
        .min(p.length)
        .min(MAX_CHUNK_BYTES as u64);
    let buf = read_slice(&mut file, p.offset, want)?;

    let bytes = buf.len() as u64;
    let (data, encoding) = encode_payload(&buf, &p.encoding)?;

    serialize(FsReadResult {
        data: Some(data),
        encoding,
        bytes,
        size,
        eof: p.offset.saturating_add(bytes) >= size,
        etag,
        mode,
        mtime_ns,
        unchanged: false,
    })
}

pub fn list(app: &App, params: &Value) -> Result<Value, Box<ErrorData>> {
    let p: FsListParams = serde_json::from_value(params.clone())
        .map_err(|e| invalid(format!("fs.list params: {e}")))?;

    // 本段只做 depth=1（递归列表要 cursor + 预算，单独一段）
    if p.recursive || p.max_depth > SUPPORTED_MAX_DEPTH {
        return Err(unsupported(
            "only max_depth=1 is supported; recursive listing is not implemented yet",
        ));
    }
    // 上限是硬的：0 或超过 10000 都拒绝，不许"无上限列表"
    if p.max_entries == 0 || p.max_entries > HARD_MAX_ENTRIES {
        return Err(too_large(format!(
            "max_entries must be in [1, {HARD_MAX_ENTRIES}], got {}",
            p.max_entries
        )));
    }
    if p.order != "name" {
        return Err(unsupported(format!(
            "order={} is not implemented; only name",
            p.order
        )));
    }

    let path = distro_path(app, &p.path, p.cwd.as_deref())?;
    verify_no_symlink_chain(&app.allow, &path)?;

    serialize(list_dir(&path, &p)?)
}

/// 目录枚举本体（安全检查已在 `list` 里做完）。
///
/// 抽成独立函数有两个原因：① 让"截断标记"这类纯逻辑能被单测直接覆盖；
/// ② 提醒读者**安全判定不在这个函数里**——它只负责枚举，谁调用它谁负责先校验。
pub(crate) fn list_dir(dir_path: &Path, p: &FsListParams) -> Result<FsListResult, Box<ErrorData>> {
    // 只收集 (name, path)，**不 stat**：截断的取舍只看名字，所以 stat 可以推迟到
    // 最终留下的那 N 个身上——大目录下 syscall 从「条目数」降到「上限数」。
    let mut cand: Vec<(String, PathBuf)> = Vec::new();
    let mut scanned: u64 = 0;
    let mut visible: u64 = 0;

    let dir = std::fs::read_dir(dir_path)
        .map_err(|e| io_error(format!("cannot list {}: {e}", dir_path.display())))?;

    for item in dir {
        let item = item
            .map_err(|e| io_error(format!("cannot read entry in {}: {e}", dir_path.display())))?;
        scanned += 1;

        let name = item.file_name().to_string_lossy().into_owned();
        if !p.include_hidden && name.starts_with('.') {
            continue; // 滤掉 ≠ 截断（04 §2.5）：隐藏项不计入 visible
        }
        visible += 1;
        cand.push((name, item.path()));

        // **先排序再裁**：按 readdir 顺序裁会让"截断出哪几个"取决于文件系统，
        // 同一目录两次调用可能给出不同子集，而调用方只看到 truncated:true。
        // 内存上界 2×上限：超过就排一次、裁回上限，避免大目录把名字全囤在内存里。
        // 不变式：`cand` 始终是「见过的可见项里、按 name 最小的至多 max_entries 个」，
        // 故循环结束时恰是最小的 N 个。改成"满了就 break"会让截断子集重新取决于 readdir
        // 顺序（同目录两次调用可能不同，而调用方只看到 truncated:true）。
        if cand.len() > p.max_entries.saturating_mul(2).max(1) {
            cand.sort_by(|a, b| a.0.cmp(&b.0));
            cand.truncate(p.max_entries);
        }
    }

    cand.sort_by(|a, b| a.0.cmp(&b.0));
    let truncated = visible > p.max_entries as u64;
    cand.truncate(p.max_entries);

    let mut entries: Vec<FsEntry> = Vec::with_capacity(cand.len());
    for (name, full) in cand {
        // symlink_metadata：**不跟随**（跟随会绕过 allowlist 检查，04 §2.5）
        let meta = std::fs::symlink_metadata(&full)
            .map_err(|e| io_error(format!("cannot stat {}: {e}", full.display())))?;
        let kind = FsEntry::kind_of(&meta);

        let link_target = if kind == "symlink" {
            // 断链的 read_link 也能成功（它读的是链接本身），所以这里报错就是真异常
            match std::fs::read_link(&full) {
                Ok(target) => Some(target.to_string_lossy().into_owned()),
                Err(e) => {
                    return Err(io_error(format!(
                        "cannot read link target of {}: {e}",
                        full.display()
                    )))
                }
            }
        } else {
            None
        };

        entries.push(FsEntry {
            name,
            entry_type: kind.to_string(),
            size: stat_opt(p.include_stat, || meta.len()),
            mtime_ns: stat_opt(p.include_stat, || {
                meta.mtime() * 1_000_000_000 + meta.mtime_nsec()
            }),
            mode: stat_opt(p.include_stat, || meta.permissions().mode() & 0o7777),
            link_target,
        });
    }

    Ok(FsListResult {
        entries,
        truncated,
        scanned,
    })
}

/// `include_stat=false` 时省掉这三个字段（调用方只要名字时不用付 syscall）。
fn stat_opt<T>(include: bool, f: impl FnOnce() -> T) -> Option<T> {
    if include {
        Some(f())
    } else {
        None
    }
}

/// 从 `offset` 读 `want` 字节。抽出来是为了能被单测直接覆盖（`read` 会因为
/// 前置的 allowlist/stat 而难以构造纯切片用例）。
pub(crate) fn read_slice(
    file: &mut std::fs::File,
    offset: u64,
    want: u64,
) -> Result<Vec<u8>, Box<ErrorData>> {
    let mut buf: Vec<u8> = Vec::with_capacity(want as usize);
    if want == 0 {
        return Ok(buf);
    }
    file.seek(SeekFrom::Start(offset))
        .map_err(|e| io_error(format!("seek to {offset} failed: {e}")))?;
    file.take(want)
        .read_to_end(&mut buf)
        .map_err(|e| io_error(format!("read failed: {e}")))?;
    Ok(buf)
}

pub(crate) fn encode_payload(buf: &[u8], requested: &str) -> Result<(String, String), Box<ErrorData>> {
    match requested {
        "utf8" => match std::str::from_utf8(buf) {
            Ok(text) => Ok((text.to_string(), "utf8".to_string())),
            Err(_) => Err(io_error(
                "encoding=utf8 was requested but the bytes are not valid UTF-8; \
                 use auto or base64 (we never substitute U+FFFD)",
            )),
        },
        "base64" => Ok((b64::encode(buf), "base64".to_string())),
        // auto：能当 UTF-8 就用原文，否则整个载荷 base64（**绝不 lossy**）
        _ => Ok(match std::str::from_utf8(buf) {
            Ok(text) => (text.to_string(), "utf8".to_string()),
            Err(_) => (b64::encode(buf), "base64".to_string()),
        }),
    }
}

/// 判定平面并拿到 distro 绝对路径；win32 平面在这里是**错误**（fs.* 只服务 distro）。
fn distro_path(app: &App, raw: &str, cwd: Option<&str>) -> Result<PathBuf, Box<ErrorData>> {
    let route = classify(raw, cwd, &app.bound_distro, &app.allow)?;
    match route.plane {
        Plane::Distro => route
            .distro_path
            .ok_or_else(|| internal("classify returned distro plane without a path")),
        Plane::Win32 => Err(path_not_allowed(
            Reason::PlaneWin32,
            "path is on the win32 plane; use host file APIs instead",
        )),
    }
}

fn serialize<T: serde::Serialize>(value: T) -> Result<Value, Box<ErrorData>> {
    serde_json::to_value(&value).map_err(|e| internal(format!("serialize result: {e}")))
}

fn invalid(msg: String) -> Box<ErrorData> {
    Box::new(ErrorData::new(ErrorCode::InvalidParams).message(msg))
}

fn too_large(msg: String) -> Box<ErrorData> {
    Box::new(
        ErrorData::new(ErrorCode::PayloadTooLarge)
            .reason(Reason::Field)
            .message(msg),
    )
}

fn unsupported(msg: impl Into<String>) -> Box<ErrorData> {
    Box::new(ErrorData::new(ErrorCode::Unsupported).message(msg.into()))
}

fn io_error(msg: impl Into<String>) -> Box<ErrorData> {
    Box::new(ErrorData::new(ErrorCode::IoError).message(msg.into()))
}

fn path_not_allowed(reason: Reason, msg: impl Into<String>) -> Box<ErrorData> {
    Box::new(
        ErrorData::new(ErrorCode::PathNotAllowed)
            .reason(reason)
            .message(msg.into()),
    )
}

fn internal(msg: impl Into<String>) -> Box<ErrorData> {
    Box::new(ErrorData::new(ErrorCode::Internal).message(msg.into()))
}
