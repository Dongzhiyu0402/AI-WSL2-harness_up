//! 所有阈值常量集中于此（08 §1 / §5：常量不许散落各处）。
//!
//! 每一个数字都能指回 04 的某一节，改之前先改规格。

/// 单帧硬上限 16 MiB（04 §1.4）。超限 → `PAYLOAD_TOO_LARGE` 并丢弃该帧继续服务。
pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// 内联阈值 64 KiB（04 §2.8）：执行输出的内联目标，也是 stdin 内联上限。
pub const MAX_INLINE_BYTES: usize = 64 * 1024;
pub const MAX_STDIN_INLINE_BYTES: usize = 65_536;

/// 单次分片上限 8 MiB（04 §2.8，base64 后 10.7 MiB，仍在 16 MiB 帧内）。
pub const MAX_CHUNK_BYTES: usize = 8 * 1024 * 1024;

/// 单个 argv 元素字节上限 = 内核 `MAX_ARG_STRLEN` = 32 × PAGE_SIZE（04 §2.2）。
/// 这是内核硬常量，不随 `RLIMIT_STACK` 变，所以可以写死。
pub const MAX_ARGV_STRLEN: usize = 131_072;

/// argv 元素个数上限（04 §2.2）。
pub const MAX_ARGV_COUNT: usize = 4096;

/// argv 总字节的**封顶值**；真实上限是 `min(本值, RLIMIT_STACK/4)`（D27）。
pub const MAX_ARGV_TOTAL_CAP: u64 = 1_048_576;

/// env 条目数上限（04 §2.2）。
pub const MAX_ENV_COUNT: usize = 256;

/// 会话默认 TTL（04 §3.3）。
pub const SESSION_TTL_MS: u64 = 300_000;

/// 每连接 in-flight 上限（04 §6.3）。
pub const MAX_INFLIGHT_OPS: u32 = 8;

/// 会话数上限（04 §2.1）。
pub const MAX_SESSIONS: u32 = 64;

/// exec 默认超时（04 §2.2）。
pub const DEFAULT_TIMEOUT_MS: u64 = 120_000;
pub const MIN_TIMEOUT_MS: u64 = 1_000;
pub const MAX_TIMEOUT_MS: u64 = 3_600_000;

/// exec 输出上限默认值与取值范围（04 §2.2，按 stdout/stderr 各计）。
pub const DEFAULT_MAX_OUTPUT_BYTES: u64 = 1_048_576;
pub const MIN_MAX_OUTPUT_BYTES: u64 = 4096;
pub const MAX_MAX_OUTPUT_BYTES: u64 = 16_777_216;

/// `PATH_MAX`（04 §2.7.2 裁定 2：超长路径 → `BAD_PATH` + `reason:"too_long"`）。
pub const PATH_MAX: usize = 4096;

/// `RLIM_INFINITY` 的 u64 表示（`rlim_t` 在 linux x86_64 上是 u64）。
pub const RLIM_INFINITY_U64: u64 = u64::MAX;

/// D27：`max_argv_total = min(1 MiB, RLIMIT_STACK/4)`。
///
/// 这里只放**纯函数**——读 `RLIMIT_STACK` 是 syscall，放在 `execops`（proto 不许有 IO）。
/// 传 `RLIM_INFINITY_U64` 时封顶到 [`MAX_ARGV_TOTAL_CAP`]。
///
/// 注意：不做"太小就兜底到某个默认值"——`RLIMIT_STACK` 真的为 0 时上限就是 0，
/// 让第一次 exec 大声失败，比偷偷放行到被内核 `E2BIG` 打回更好查。
pub fn clamp_argv_total(rlimit_stack_bytes: u64) -> u64 {
    if rlimit_stack_bytes == RLIM_INFINITY_U64 {
        return MAX_ARGV_TOTAL_CAP;
    }
    let quarter = rlimit_stack_bytes / 4;
    if quarter < MAX_ARGV_TOTAL_CAP {
        quarter
    } else {
        MAX_ARGV_TOTAL_CAP
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_8mib_stack_gives_cap() {
        // 默认栈 8 MiB → 2 MiB → 封顶到 1 MiB
        assert_eq!(clamp_argv_total(8 * 1024 * 1024), MAX_ARGV_TOTAL_CAP);
    }

    #[test]
    fn small_stack_shrinks_limit() {
        // D27 的场景：用户把栈调到 2 MiB → 上限降到 512 KiB
        assert_eq!(clamp_argv_total(2 * 1024 * 1024), 512 * 1024);
        assert_eq!(clamp_argv_total(1024 * 1024), 256 * 1024);
    }

    #[test]
    fn infinite_stack_is_capped_not_infinite() {
        assert_eq!(clamp_argv_total(RLIM_INFINITY_U64), MAX_ARGV_TOTAL_CAP);
    }

    #[test]
    fn zero_stack_is_literal_not_defaulted() {
        // 禁止兜底默认值（04 §4.3 纪律）：0 就是 0
        assert_eq!(clamp_argv_total(0), 0);
    }

    #[test]
    fn kernel_arg_strlen_is_32_pages() {
        assert_eq!(MAX_ARGV_STRLEN, 32 * 4096);
    }
}
