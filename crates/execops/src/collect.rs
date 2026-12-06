//! 输出收集：**按上限截断，但如实回真实总字节数**（04 §2.2）。
//!
//! 两个都不能省：
//! - 截断是为了内存有界（`max_output_bytes` 之后不涨）。
//! - 真实总字节是为了让调用方能判断"我看到的 1 MiB 是全部还是前 1 MiB"。
//!   少了它，`stdout_truncated` 就不会被发现——测试用例正是用它判断"是否漏收了输出"。
//!
//! **超过上限之后必须继续读**：一旦停止读，子进程会因管道写满而阻塞，
//! 表现成"命令莫名卡住"，而 `timed_out` 会把这个卡住误报成命令自己的问题。

use std::io::Read;

/// 读的结果。`buf` 最多 `cap` 字节，`total` 是真实总字节。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Collected {
    pub buf: Vec<u8>,
    pub total: u64,
    pub truncated: bool,
}

impl Collected {
    /// 本次是否发生了截断（`total > buf.len()`）。
    pub fn is_truncated(&self) -> bool {
        self.truncated
    }
}

/// 阻塞读到底（EOF），最多保留 `cap` 字节。
///
/// 用固定 64 KiB 缓冲循环，不 `read_to_end`：后者会把内存推到"子进程输出多少就多少"，
/// 那条路径在 `yes` 这种命令上一秒就能把内存打满。
pub fn drain<R: Read>(mut reader: R, cap: usize) -> std::io::Result<Collected> {
    let mut buf: Vec<u8> = Vec::new();
    let mut total: u64 = 0;
    let mut chunk = [0u8; 64 * 1024];
    let mut truncated = false;

    loop {
        let n = match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        total += n as u64;

        if buf.len() < cap {
            let room = cap - buf.len();
            let take = if n < room { n } else { room };
            buf.extend_from_slice(&chunk[..take]);
            if take < n {
                truncated = true;
            }
        } else {
            truncated = true;
        }
        // 注意这里**没有** break：截断之后继续读，否则子进程会被管道写满卡死。
    }

    Ok(Collected {
        buf,
        total,
        truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_everything_under_cap() {
        let data = b"hello".to_vec();
        let got = drain(&data[..], 64).expect("drain");
        assert_eq!(got.buf, b"hello");
        assert_eq!(got.total, 5);
        assert!(!got.truncated);
    }

    #[test]
    fn truncates_but_reports_true_total() {
        // 1 MiB 输出、上限 16 字节：buf 只留 16，total 必须是 1048576
        let data = vec![b'x'; 1024 * 1024];
        let got = drain(&data[..], 16).expect("drain");
        assert_eq!(got.buf.len(), 16);
        assert_eq!(got.total, 1024 * 1024, "真实总字节数不许跟着截断变小");
        assert!(got.truncated);
    }

    #[test]
    fn exact_cap_is_not_truncated() {
        // 边界语义：恰好等于上限必须算"没截断"（04 §2.2 的同一条纪律）
        let data = vec![b'x'; 16];
        let got = drain(&data[..], 16).expect("drain");
        assert_eq!(got.buf.len(), 16);
        assert_eq!(got.total, 16);
        assert!(!got.truncated);
    }

    #[test]
    fn empty_output() {
        let data: Vec<u8> = Vec::new();
        let got = drain(&data[..], 16).expect("drain");
        assert!(got.buf.is_empty());
        assert_eq!(got.total, 0);
        assert!(!got.truncated);
    }
}
