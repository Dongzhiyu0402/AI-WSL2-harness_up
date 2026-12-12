//! `exec.mounts` 的校验（04 §4.3 的 opt-in 挂载）。
//!
//! 沙箱默认只挂 `cwd`，所以 `cargo`/`npm` 装在 `$HOME` 里时沙箱内看不见它们。
//! 让调用方**显式**要求挂载，比"默认放开整份 $HOME"安全得多——后者会把
//! `~/.ssh`、`~/.gnupg` 一起交出去，而且给用户一种"已经沙箱了"的错觉。
//!
//! 三条硬规则各自对应一种"沙箱被自己人打开"的方式，见 [`mount_plan`]。

use std::path::{Component, Path};

use proto::{ErrorCode, ErrorData, MountSpec, Reason};

/// 带字段名的 `INVALID_PARAMS`。本地定义而不复用：`ops_exec` 与 `ops_fs` 里那两个
/// 同名函数签名不同（一个有 `field`/`reason`，一个没有），混用会编译不过——
/// "同名不等于同义"在这类小工具函数上尤其容易踩。
fn invalid(field: &str, msg: String) -> Box<ErrorData> {
    Box::new(ErrorData::new(ErrorCode::InvalidParams).field(field).message(msg))
}

fn too_large(reason: Reason, msg: String) -> Box<ErrorData> {
    Box::new(
        ErrorData::new(ErrorCode::PayloadTooLarge)
            .reason(reason)
            .message(msg),
    )
}

/// 每次 exec 最多显式挂多少个：防"一次挂十几个目录"的误用变成常态。
const MAX_MOUNTS: usize = 16;

/// 把 `params.mounts` 校验并归一成 `(宿主, 沙箱内, 是否可写)`。
///
/// 三条硬规则（每条都对应一种"沙箱被自己人打开"的方式）：
/// 1. **`src` 必须过 allowlist**：否则等于用挂载绕开 `fs.*` 的越界检查。
/// 2. **`dst` 只许落在 `$HOME` 之下**：否则 `dst:/etc/ssl` 就能把宿主任何文件塞进系统目录，
///    沙箱的只读 bind 全被覆盖——这比越界读更严重，因为它伪造了系统文件。
/// 3. **`dst` 不许含 `..`、不许是 `/`**：词法上越界也是越界。
pub(crate) fn mount_plan(
    allow: &execops::AllowList,
    home: &Path,
    specs: &[MountSpec],
) -> Result<Vec<(String, String, bool)>, Box<ErrorData>> {
    if specs.len() > MAX_MOUNTS {
        return Err(too_large(
            Reason::Field,
            format!("mounts has {} entries, limit is {MAX_MOUNTS}", specs.len()),
        ));
    }

    let mut out = Vec::with_capacity(specs.len());
    for m in specs {
        let src = Path::new(&m.src);
        if allow.denied(src).is_some() || allow.longest_root_containing(src).is_none() {
            return Err(Box::new(
                ErrorData::new(ErrorCode::PathNotAllowed)
                    .reason(Reason::OutsideAllowlist)
                    .message(format!("mount src is outside the allowlist: {}", m.src)),
            ));
        }

        let dst = m.dst.clone().unwrap_or_else(|| m.src.clone());
        if !dst.starts_with('/') {
            return Err(invalid("mounts.dst", format!("dst must be absolute: {dst}")));
        }
        if dst == "/" {
            return Err(invalid(
                "mounts.dst",
                "dst must not be the host root".to_string(),
            ));
        }
        if Path::new(&dst)
            .components()
            .any(|c| matches!(c, Component::ParentDir))
        {
            return Err(invalid(
                "mounts.dst",
                format!("dst must not contain `..`: {dst}"),
            ));
        }
        if !Path::new(&dst).starts_with(home) {
            return Err(Box::new(
                ErrorData::new(ErrorCode::PathNotAllowed)
                    .reason(Reason::OutsideAllowlist)
                    .message(format!(
                        "mount dst must live under HOME ({}): {dst}",
                        home.display()
                    )),
            ));
        }

        let rw = match m.mode.as_str() {
            "ro" => false,
            "rw" => true,
            other => {
                return Err(invalid(
                    "mounts.mode",
                    format!("mode must be ro|rw, got `{other}`"),
                ))
            }
        };
        out.push((m.src.clone(), dst, rw));
    }
    Ok(out)
}
