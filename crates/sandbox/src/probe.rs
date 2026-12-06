//! A10 断言（uid 映射必须用「文件属主往返」判定，**不许读 `uid_map` 文本**）。
//!
//! 04 §4.6.0 的三条理由决定了判据：
//! ① `uid_map` 的 outside 列按**读取者所在 user namespace** 渲染，宿主读与沙箱内读
//!    会打出不同数字；② bwrap 在非特权路径上可能经中间 ns，真值要沿 `ns/user` 链换算；
//! ③ 非特权进程在内核层面**不可能**把 outside-uid 0 写进自己的映射——文本与内核规则
//!    冲突时说明读错了，不是真的提权。
//!
//! 所以判据只有一条无歧义的路：**沙箱内写一个文件，宿主侧看属主**，
//! 外加**沙箱内自己报 `id -u`**。两条都要，缺一条会漏掉"看起来对但走了中间 ns"的情形。
//!
//! 本文件是**纯函数**：只做判据与参数构造，spawn 在 `execops`。

use proto::Reason;

/// 探针在沙箱内要写出的两个文件（路径都是宿主与沙箱都可见的绝对路径）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UidProbeSpec {
    /// `<scratch>/uidprobe`
    pub dir: String,
    /// `<dir>/in_id` —— 沙箱内 `id -u` 的输出
    pub in_id_file: String,
    /// `<dir>/f` —— 沙箱内创建的空文件，宿主侧断其属主
    pub owner_file: String,
}

impl UidProbeSpec {
    pub fn from_scratch(scratch: &str) -> Self {
        let dir = format!("{}/uidprobe", scratch.trim_end_matches('/'));
        Self {
            in_id_file: format!("{dir}/in_id"),
            owner_file: format!("{dir}/f"),
            dir,
        }
    }
}

/// 便捷构造（`execops` 只有 scratch 一个输入）。
pub fn a10_spec(scratch: &str) -> UidProbeSpec {
    UidProbeSpec::from_scratch(scratch)
}

/// 沙箱内执行的脚本：写 `id -u`，再建一个空文件。
///
/// 路径用单引号包起来（scratch 由我们生成，但仍按不可信处理——一旦这里漏了引号，
/// 路径里有空格就会让断言"看起来通过但没写文件"）。
pub fn a10_inner_script(spec: &UidProbeSpec) -> String {
    format!(
        "id -u > {} && : > {}",
        sh_quote(&spec.in_id_file),
        sh_quote(&spec.owner_file)
    )
}

/// POSIX shell 单引号转义。
fn sh_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for ch in s.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

/// A10 的判定结果。**没有 `Pass` 之外的"大概没事"档**：任一条不符就 fail-closed。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UidAssertOutcome {
    /// 两条都过：属主 == 调用者 uid，且沙箱内 `id -u` == 调用者 uid。
    Pass { inside_uid: u32 },
    /// S3b：沙箱内变成 `65534`(nobody)。这是「显式 --uid 与当前 bwrap 不兼容」的
    /// 确定性信号，必须整体 fail-closed，不许悄悄去掉参数了事。
    NotMapped { inside_uid: u32 },
    /// S3c：写出去的文件不归调用者所有。
    OwnerMismatch { host_owner: u32, expected: u32 },
    /// 属主对但沙箱内自报的 uid 不对 —— 说明映射里有不可见的一层。
    InsideMismatch { inside_uid: u32, expected: u32 },
    /// `in_id` 读不出数字（文件没写出来 / 内容不是数字）。
    ReadFailed { raw: String },
}

/// A10 判据。纯函数，便于单测穷举。
///
/// 判定顺序是**故意的**：先看 65534（S3b，最具体的诊断），再看属主（S3c），
/// 最后看沙箱内自报值。换个顺序会让"nobody"被报成 `uid_mapping_mismatch`，
/// 而这两者的修法完全不同（前者是 bwrap 版本/参数问题，后者是映射问题）。
pub fn evaluate_a10(host_owner: u32, inside_id_text: &str, expected: u32) -> UidAssertOutcome {
    let raw = inside_id_text.trim();
    let inside_uid = match raw.parse::<u32>() {
        Ok(v) => v,
        Err(_) => {
            return UidAssertOutcome::ReadFailed {
                raw: raw.to_string(),
            }
        }
    };

    if inside_uid == 65534 && expected != 65534 {
        return UidAssertOutcome::NotMapped {
            inside_uid: 65534,
        };
    }
    if host_owner != expected {
        return UidAssertOutcome::OwnerMismatch {
            host_owner,
            expected,
        };
    }
    if inside_uid != expected {
        return UidAssertOutcome::InsideMismatch {
            inside_uid,
            expected,
        };
    }
    UidAssertOutcome::Pass { inside_uid }
}

impl UidAssertOutcome {
    pub fn is_pass(&self) -> bool {
        matches!(self, UidAssertOutcome::Pass { .. })
    }

    /// 映射成协议 `reason`（04 §2.7.1 的三个 uid 类 reason，必须分开报）：
    /// 修法各不相同——`uid_not_mapped` 是 bwrap 参数问题，
    /// `uid_mapping_mismatch` 是映射问题，`escape_assertion_failed` 是探针本身没跑成。
    pub fn reason(&self) -> Option<Reason> {
        match self {
            UidAssertOutcome::Pass { .. } => None,
            UidAssertOutcome::NotMapped { .. } => Some(Reason::UidNotMapped),
            UidAssertOutcome::OwnerMismatch { .. } => Some(Reason::UidMappingMismatch),
            UidAssertOutcome::InsideMismatch { .. } => Some(Reason::UidMappingMismatch),
            UidAssertOutcome::ReadFailed { .. } => Some(Reason::EscapeAssertionFailed),
        }
    }

    /// 写进 `detail` 的人类可读一行（不许带文件内容）。
    pub fn describe(&self) -> String {
        match self {
            UidAssertOutcome::Pass { inside_uid } => {
                format!("A10 ok: host owner == inside id -u == {inside_uid}")
            }
            UidAssertOutcome::NotMapped { inside_uid } => {
                format!("A10 failed: inside id -u = {inside_uid} (nobody, uid not mapped)")
            }
            UidAssertOutcome::OwnerMismatch {
                host_owner,
                expected,
            } => format!("A10 failed: file owner = {host_owner}, expected {expected}"),
            UidAssertOutcome::InsideMismatch {
                inside_uid,
                expected,
            } => format!("A10 failed: inside id -u = {inside_uid}, expected {expected}"),
            UidAssertOutcome::ReadFailed { raw } => {
                format!("A10 failed: in_id is not a uid ({raw:?})")
            }
        }
    }
}

/// 便捷：直接拿 reason（`execops` 用）。
pub fn outcome_reason(outcome: &UidAssertOutcome) -> Option<Reason> {
    outcome.reason()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pass_requires_both_checks() {
        assert!(evaluate_a10(1000, "1000\n", 1000).is_pass());
        assert_eq!(
            evaluate_a10(1000, " 1000 ", 1000),
            UidAssertOutcome::Pass { inside_uid: 1000 }
        );
    }

    #[test]
    fn nobody_is_reported_as_not_mapped_not_as_generic_mismatch() {
        // S3b 是 D29 的真实风险：报成 uid_mapping_mismatch 会让人去查映射，查半天查不到
        let o = evaluate_a10(1000, "65534", 1000);
        assert_eq!(o, UidAssertOutcome::NotMapped { inside_uid: 65534 });
        assert_eq!(o.reason(), Some(Reason::UidNotMapped));
    }

    #[test]
    fn wrong_owner_is_owner_mismatch() {
        let o = evaluate_a10(0, "1000", 1000);
        assert_eq!(
            o,
            UidAssertOutcome::OwnerMismatch {
                host_owner: 0,
                expected: 1000
            }
        );
        assert_eq!(o.reason(), Some(Reason::UidMappingMismatch));
    }

    #[test]
    fn owner_ok_but_inside_wrong_is_still_a_failure() {
        // 只测一条会漏掉"看起来对但走了中间 ns"的情形（04 §4.6.0 原文）
        let o = evaluate_a10(1000, "0", 1000);
        assert_eq!(
            o,
            UidAssertOutcome::InsideMismatch {
                inside_uid: 0,
                expected: 1000
            }
        );
        assert!(!o.is_pass());
    }

    #[test]
    fn garbage_in_id_is_read_failed() {
        let o = evaluate_a10(1000, "", 1000);
        assert_eq!(o.reason(), Some(Reason::EscapeAssertionFailed));
        assert!(matches!(o, UidAssertOutcome::ReadFailed { .. }));
    }

    #[test]
    fn spec_paths_live_under_scratch() {
        let s = a10_spec("/home/u/.cache/wslbridge/scratch/s-1/");
        assert_eq!(s.dir, "/home/u/.cache/wslbridge/scratch/s-1/uidprobe");
        assert!(s.in_id_file.starts_with(&s.dir));
        assert!(s.owner_file.starts_with(&s.dir));
    }

    #[test]
    fn script_quotes_paths() {
        let s = a10_spec("/state/scratch/s 1");
        let script = a10_inner_script(&s);
        assert!(script.contains("id -u"));
        assert!(script.contains("'/state/scratch/s 1/uidprobe/in_id'"));
        assert!(script.contains("'/state/scratch/s 1/uidprobe/f'"));
    }

    #[test]
    fn single_quotes_in_paths_are_escaped() {
        let s = a10_spec("/state/scr/its'scratch");
        let script = a10_inner_script(&s);
        // ' -> '\'' 转义，脚本不会因为路径里的单引号提前闭合
        assert!(script.contains("'\\''"));
        assert!(!script.contains("'''"));
    }
}
