//! `/etc` 的三个已知例外（04 §4.4）。
//!
//! `--ro-bind /etc /etc` 在三种情况下会坏，共同点是**在沙箱里看起来一切正常，
//! 只有真正联网或加载库时才炸**：
//!
//! | 文件 | 问题 | 处理 |
//! |---|---|---|
//! | `/etc/resolv.conf` | 常是指向 `/mnt/wslg/resolv.conf` 的符号链接；`/mnt` 不挂 → 悬空 → DNS 全废 | 复制内容到状态目录，`--ro-bind` 到 `/etc/resolv.conf` |
//! | `/etc/hosts` | 同上 | 同上 |
//! | `/etc/ld.so.preload` | 宿主被注入过 preload 会带进沙箱 | 用空文件覆盖，并记审计 |
//!
//! **只处理"链接指向沙箱外"的情况**：`/etc/resolv.conf` 若是普通文件，它本来就在
//! `--ro-bind /etc` 里；复制一遍只是多一次 IO 和一份可能过期的副本。
//!
//! 覆盖**在启动时算一次**并缓存进 `Ready`：每次 exec 都复制两份文件会把 2.5ms 的路径拖慢。
//! 代价是 VPN 切换后要重启后端才生效——写进限制，不藏着。

use std::path::Path;

use crate::ensure_dir;

/// 启动时算好的挂载覆盖：`(宿主路径, 沙箱内目标)`。
#[derive(Debug, Clone, Default)]
pub struct EtcOverrides {
    /// 逐条 `--ro-bind <host> <dst>`，在 `--ro-bind /etc /etc` **之后**生效。
    pub binds: Vec<(String, String)>,
    /// 被掩掉的文件（供审计：`ld.so.preload` 这类）。
    pub masked: Vec<String>,
}

/// **覆盖当前是否真的接进 argv。**
///
/// 之所以要有这个常量而不是靠注释：`prepare()` 会复制文件、上层会打审计日志，
/// 若 argv 那边没接（见 `sandbox::argv` 里的说明），日志就会**报告一个没发生的事实**——
/// "日志说有覆盖、实际没有"比"没有日志"危险得多。
pub const ACTIVE: bool = false;

const COPIED: [&str; 2] = ["/etc/resolv.conf", "/etc/hosts"];
const PRELOAD: &str = "/etc/ld.so.preload";

/// 探测并准备覆盖。**永不失败**：拿不到就退回"不覆盖"。
///
/// 理由：没有 DNS 是"某些命令会失败"，起不来是"全都失败"，后者严重得多。
pub fn prepare(state_root: &Path) -> EtcOverrides {
    let dir = state_root.join("etc-overrides");
    let mut out = EtcOverrides::default();

    for src in COPIED {
        let src = Path::new(src);
        if !needs_copy(src) {
            continue;
        }
        let name = src.file_name().unwrap_or_default();
        let dst_file = dir.join(name);
        if copy_into(src, &dst_file, &dir).is_ok() {
            out.binds
                .push((dst_file.display().to_string(), src.display().to_string()));
        }
    }

    let preload = Path::new(PRELOAD);
    if is_injected_preload(preload) {
        let empty = dir.join("ld.so.preload.empty");
        if copy_into(Path::new("/dev/null"), &empty, &dir).is_ok() {
            out.binds
                .push((empty.display().to_string(), PRELOAD.to_string()));
            out.masked.push(PRELOAD.to_string());
        }
    }

    out
}

/// 是否需要副本：**只有"是符号链接且目标落在沙箱外"**才需要。
///
/// 判据用 `symlink_metadata` + `read_link`，不用 `exists()`——后者会跟着链接走，
/// 宿主侧能看到 `/mnt`，于是这个例外会被漏掉，症状是"沙箱里 DNS 莫名其妙不通"。
fn needs_copy(path: &Path) -> bool {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(_) => return false, // 文件不存在：没有可覆盖的
    };
    if !meta.file_type().is_symlink() {
        return false; // 普通文件已在 --ro-bind /etc 里
    }
    match std::fs::read_link(path) {
        Ok(target) => {
            let t = target.to_string_lossy();
            t.starts_with("/mnt") || t.starts_with("/run")
        }
        Err(_) => true, // 读不出目标：当它是坏的，复制内容更安全
    }
}

/// `ld.so.preload` 存在且非空 → 宿主被注入过，必须掩掉。
fn is_injected_preload(path: &Path) -> bool {
    match std::fs::metadata(path) {
        Ok(m) => m.is_file() && m.len() > 0,
        Err(_) => false,
    }
}

fn copy_into(src: &Path, dst: &Path, dir: &Path) -> std::io::Result<()> {
    ensure_dir(dir).map_err(|e| std::io::Error::other(format!("{e:?}")))?;
    std::fs::copy(src, dst)?;
    // 0644：沙箱内以调用方身份读，不需要可执行位
    std::fs::set_permissions(dst, std::os::unix::fs::PermissionsExt::from_mode(0o644))
}

/// 供审计日志用的一句话；没有掩掉任何东西时返回 `None`。
pub fn describe_masked(overrides: &EtcOverrides) -> Option<String> {
    (!overrides.masked.is_empty())
        .then(|| format!("masked in sandbox: {}", overrides.masked.join(", ")))
}

/// 把覆盖列表展开成 argv 片段（`--ro-bind host dst` 三元组）。
pub fn bind_args(overrides: &EtcOverrides) -> Vec<String> {
    let mut out = Vec::new();
    for (host, dst) in &overrides.binds {
        out.push("--ro-bind".to_string());
        out.push(host.clone());
        out.push(dst.clone());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn tmpdir(tag: &str) -> PathBuf {
        let base = crate::state_root().expect("state root");
        let d = base.join(format!("test-etc-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        ensure_dir(&d).expect("mkdir");
        d
    }

    #[test]
    fn regular_file_needs_no_copy() {
        let d = tmpdir("regular");
        let f = d.join("resolv.conf");
        std::fs::write(&f, b"nameserver 127.0.0.53\n").expect("write");
        assert!(!needs_copy(&f), "普通文件已由 --ro-bind /etc 覆盖");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn symlink_out_of_tree_needs_copy() {
        let d = tmpdir("link");
        let f = d.join("resolv.conf");
        std::os::unix::fs::symlink("/mnt/wslg/resolv.conf", &f).expect("symlink");
        assert!(needs_copy(&f), "指向 /mnt 的链接在沙箱内会悬空");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn symlink_inside_etc_is_fine() {
        let d = tmpdir("inlink");
        let f = d.join("resolv.conf");
        std::os::unix::fs::symlink("/etc/resolv.conf.real", &f).expect("symlink");
        assert!(!needs_copy(&f), "目标仍在 /etc 树内，ro-bind /etc 能覆盖");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn missing_files_produce_no_override() {
        let d = tmpdir("missing");
        assert!(!needs_copy(&d.join("nope.conf")));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn bind_args_are_ro_bind_triplets() {
        let o = EtcOverrides {
            binds: vec![("/state/etc/resolv.conf".into(), "/etc/resolv.conf".into())],
            masked: vec![],
        };
        assert_eq!(
            bind_args(&o),
            vec!["--ro-bind", "/state/etc/resolv.conf", "/etc/resolv.conf"]
        );
    }
}
