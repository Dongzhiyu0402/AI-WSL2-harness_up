//! `fs.write`（04 §2.4）—— **只实现 `atomic` 模式**。
//!
//! 四条不可让的纪律，每条都对应一种真实故障：
//! 1. **temp + rename**：崩溃时目标文件不许半写。写到 `<target>.wslbridge-tmp-<id>` 再 `rename()`。
//!    直接 `open(target, O_TRUNC)` 的写法在断电时会留下 0 字节文件——比报错严重得多，
//!    因为它看起来"写成功了"。
//! 2. **`expect_etag` 必须真实现**：两个 Harness 同时改一个文件时，静默丢写比报错更糟。
//! 3. **`create_parents=false` 时不建目录**：自动建目录 = 意外的目录结构污染（04 §2.4）。
//! 4. **`stream` 模式明确拒绝**：不静默降级成"一次塞完"，那会在 8 MiB 以上悄悄改变内存与失败行为。

use std::fs::{OpenOptions, Permissions};
use std::io::Write as _;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

use serde_json::Value;

use execops::open::{etag_of, open_ro, verify_no_symlink_chain};
use execops::b64;
use proto::{
    ErrorCode, ErrorData, FsWriteParams, FsWriteResult, Reason, WriteMode, MAX_CHUNK_BYTES,
};

use crate::app::App;
use crate::ops_fs::{distro_path, invalid, io_error, too_large, unsupported};

pub fn write(app: &App, params: &Value) -> Result<Value, Box<ErrorData>> {
    let p: FsWriteParams = serde_json::from_value(params.clone())
        .map_err(|e| invalid(format!("fs.write params: {e}")))?;

    if p.write_mode == WriteMode::Stream {
        return Err(unsupported(
            "write_mode=stream 未实现（M1-T1c 只支持 atomic；>8MiB 请分多次 atomic 或等 M1-T2）",
        ));
    }

    let raw = p
        .data
        .as_deref()
        .ok_or_else(|| invalid("data is required when write_mode=atomic".to_string()))?;

    let bytes: Vec<u8> = match p.encoding.as_deref().unwrap_or("utf8") {
        "utf8" => raw.as_bytes().to_vec(),
        "base64" => b64::decode(raw).ok_or_else(|| {
            invalid("data is not valid base64 (strict RFC 4648: length%4==0, no whitespace)".to_string())
        })?,
        other => {
            return Err(invalid(format!(
                "encoding must be utf8|base64, got {other}（写入不接受 auto：猜错就是把二进制当文本写坏）"
            )))
        }
    };

    if bytes.len() > MAX_CHUNK_BYTES {
        return Err(too_large(format!(
            "atomic write accepts at most {MAX_CHUNK_BYTES} bytes, got {}（更大请用 stream，本段未实现）",
            bytes.len()
        )));
    }

    let path = distro_path(app, &p.path, p.cwd.as_deref())?;
    // 祖先不许是符号链接：词法判定挡不住链接（04 §5.2）
    verify_no_symlink_chain(&app.allow, &path)?;

    // 目标是目录 → 明确报错，不要靠 rename 的 EISDIR 去猜
    if let Ok(meta) = std::fs::symlink_metadata(&path) {
        if meta.is_dir() {
            return Err(Box::new(
                ErrorData::new(ErrorCode::IoError)
                    .reason(Reason::NotRegular)
                    .message(format!("target is a directory: {}", path.display())),
            ));
        }
    }
    let existed = std::fs::symlink_metadata(&path).is_ok();

    // 乐观并发控制：目标不存在也算 mismatch（调用方以为有旧版本）
    if let Some(expect) = p.expect_etag.as_deref() {
        let actual = match open_ro(&app.allow, &path) {
            Ok(opened) => opened
                .file
                .metadata()
                .map(|m| etag_of(&m))
                .map_err(|e| io_error(format!("cannot stat {}: {e}", path.display())))?,
            Err(_) => {
                return Err(etag_mismatch(
                    &path,
                    expect,
                    "<missing or unreadable>",
                ))
            }
        };
        if actual != expect {
            return Err(etag_mismatch(&path, expect, &actual));
        }
    }

    let parent = path
        .parent()
        .ok_or_else(|| io_error(format!("cannot determine parent of {}", path.display())))?;
    if !parent.exists() {
        if !p.create_parents {
            return Err(Box::new(
                ErrorData::new(ErrorCode::IoError)
                    .reason(Reason::NoParent)
                    .message(format!(
                        "parent directory does not exist: {}（create_parents=false 时不自动建）",
                        parent.display()
                    )),
            ));
        }
        std::fs::create_dir_all(parent).map_err(|e| {
            io_error(format!(
                "cannot create parent {}: {e}",
                parent.display()
            ))
        })?;
    }

    let tmp = temp_path(&path);
    write_atomically(&tmp, &path, &bytes, p.mode.unwrap_or(0o644) & 0o7777)?;

    let meta = std::fs::symlink_metadata(&path)
        .map_err(|e| io_error(format!("cannot stat {}: {e}", path.display())))?;

    let result = FsWriteResult {
        path: path.display().to_string(),
        bytes: bytes.len() as u64,
        etag: etag_of(&meta),
        created: !existed,
    };
    serde_json::to_value(&result).map_err(|e| io_error(format!("serialize result: {e}")))
}

/// 临时文件名：`<target>.wslbridge-tmp-<pid>-<nanos>`（04 §2.4 的约定形态）。
///
/// 用 pid + 单调纳秒，不引 uuid crate（D02：少一个供应链环节）。同进程并发写同一目标时
/// `create_new(true)` 会挡住第二个，报错比静默覆盖好。
fn temp_path(target: &Path) -> std::path::PathBuf {
    let name = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("wslbridge-write");
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = target.parent().unwrap_or(Path::new("."));
    dir.join(format!("{name}.wslbridge-tmp-{}-{nanos}", std::process::id()))
}

/// 写临时文件 → 设权限 → `rename()` 覆盖目标。
///
/// 任何一步失败都必须**删掉临时文件**：否则用户目录里会堆满 `.wslbridge-tmp-*`，
/// 而它们带着写了一半的内容，比失败本身更难解释。
fn write_atomically(
    tmp: &Path,
    target: &Path,
    bytes: &[u8],
    mode: u32,
) -> Result<(), Box<ErrorData>> {
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(tmp)
        .map_err(|e| io_error(format!("cannot create temp {}: {e}", tmp.display())))?;

    let write_result = f.write_all(bytes).and_then(|()| f.sync_all());
    drop(f);
    if let Err(e) = write_result {
        let _ = std::fs::remove_file(tmp);
        return Err(io_error(format!(
            "cannot write {}: {e}",
            tmp.display()
        )));
    }

    if let Err(e) = std::fs::set_permissions(tmp, Permissions::from_mode(mode)) {
        let _ = std::fs::remove_file(tmp);
        return Err(io_error(format!(
            "cannot chmod {} to {mode:o}: {e}",
            tmp.display()
        )));
    }

    if let Err(e) = std::fs::rename(tmp, target) {
        let _ = std::fs::remove_file(tmp);
        return Err(io_error(format!(
            "cannot rename {} -> {}: {e}",
            tmp.display(),
            target.display()
        )));
    }
    Ok(())
}

fn etag_mismatch(path: &Path, expect: &str, actual: &str) -> Box<ErrorData> {
    Box::new(
        ErrorData::new(ErrorCode::IoError)
            .reason(Reason::EtagMismatch)
            .message(format!(
                "etag mismatch for {}: expect {expect}, actual {actual}",
                path.display()
            )),
    )
}
