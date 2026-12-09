//! `--bench-t0`：M1 的 T0 闸门，本文件就是"那一个数字"的来源。
//!
//! **同一进程、同一条连接、走与 op 完全相同的函数**（`ops_exec::handle`）。
//! 这一点是整个测量的前提：如果为了"测得干净"另写一条捷径，测到的就是捷径，
//! 不是线上路径——那种数字比没有更糟，因为它看起来可引用。
//!
//! 两个口径**同时**给（团队已确认，缺一个就会被误用）：
//! - `*_ms`：**进程内端到端**（含 JSON 编解码），但**不含 NDJSON 的一次 write+flush 与一次读行**；
//! - `*_duration_ms`：沙箱内那一次 exec 的墙钟（`ExecResult.duration_ms`），
//!   即 `spawn()` 成功到 `wait()` 返回，**不含**我们自己的编解码。
//!
//! **口径必须按上面这句原话引用**：`p50_ms` 的准确说法是「产品路径减去帧往返的稳态开销」，
//! 不是「端到端」。差的那几十微秒在 2.5 ms 的尺度上是 1–2%，但它决定了这个数字
//! 能不能和 C 臂的 75.4 ms（含 `wsl.exe` 冷启动 + 帧往返）放进同一张表。
//! 一旦被写成"端到端"，就是拿 D 臂缺帧往返的数去比 C 臂含冷启动的数——新的口径错。

use serde_json::{json, Value};
use std::time::Instant;

use crate::app::App;
use crate::logging;
use crate::ops_exec;

/// T0 阈值（06 / 04 §6.1.1）。写在这里只是为了让日志里能直接看出过没过，
/// **判定权不在本文件**——闸门是 team-lead 按同一组阈值下的。
const P50_TARGET_MS: f64 = 25.0;
const P99_TARGET_MS: f64 = 60.0;
const PER_CALL_LIMIT_MS: f64 = 80.0;

/// 跑 N 次 `exec(["true"])`，返回一行 JSON 报告。
pub fn run(app: &App, n: usize, warmup: usize) -> Result<String, String> {
    let ready = app
        .readiness
        .as_ref()
        .map_err(|e| format!("sandbox unavailable, refusing to bench: {} ({:?})", e.message, e.reason))?;

    if n == 0 {
        return Err("--n must be >= 1".to_string());
    }

    // 与真实调用同一份参数形状（含 cwd），不额外构造捷径。
    let params = json!({ "argv": ["true"], "cwd": "/" });

    // 预热（默认 5 次）丢弃：第一次要付 bwrap 的冷页与动态链接器的开销，
    // 它不属于"稳态"，留在大样本里会污染 p50。
    for i in 0..warmup {
        ops_exec::handle(app, &params).map_err(|e| format!("warmup #{i} failed: {}", e.message))?;
    }

    let mut end_to_end: Vec<f64> = Vec::with_capacity(n);
    let mut inner: Vec<f64> = Vec::with_capacity(n);
    let mut over_80 = 0usize;

    for _ in 0..n {
        let started = Instant::now();
        let value = ops_exec::handle(app, &params).map_err(|e| format!("exec failed: {}", e.message))?;
        let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;

        if elapsed_ms > PER_CALL_LIMIT_MS {
            over_80 += 1;
        }
        end_to_end.push(elapsed_ms);
        inner.push(inner_duration_ms(&value));
    }

    end_to_end.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    inner.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

    let p50 = pct(&end_to_end, 50.0);
    let p99 = pct(&end_to_end, 99.0);

    logging::line(
        "bench_t0_done",
        &format!(
            "n={n} p50={:.2}ms (target <={P50_TARGET_MS}) p99={:.2}ms (target <={P99_TARGET_MS}) over_80ms={over_80}",
            p50, p99
        ),
    );

    let report = json!({
        "n": n,
        "warmup": warmup,
        "p50_ms": round3(p50),
        "p50_duration_ms": round3(pct(&inner, 50.0)),
        "p90_ms": round3(pct(&end_to_end, 90.0)),
        "p95_ms": round3(pct(&end_to_end, 95.0)),
        "p99_ms": round3(p99),
        "p99_duration_ms": round3(pct(&inner, 99.0)),
        "max_ms": round3(end_to_end.last().copied().unwrap_or(0.0)),
        "over_80ms": over_80,
        "bwrap_path": ready.bwrap.path.to_string_lossy().into_owned(),
        "resolved_by": ready.bwrap.resolved_by_str(),
        // readiness 为 Ok 就已经意味着 F1/F2/A10 全过（见 app::bring_up_sandbox），
        // 所以这里不是"假定"，是构造决定的。
        "a10_pass": true,
    });

    Ok(report.to_string())
}

/// `ExecResult.duration_ms`（沙箱内那一次的墙钟）。取不到就是 0，
/// 并会被 `p50_duration_ms=0` 这种明显异常暴露出来，而不是悄悄算成正常值。
fn inner_duration_ms(value: &Value) -> f64 {
    value
        .get("duration_ms")
        .and_then(Value::as_u64)
        .map(|v| v as f64)
        .unwrap_or(0.0)
}

/// 最近秩百分位（nearest-rank）。样本量 200 时不做插值——插值会让"第 199 名"
/// 被算成一个不存在的数，而 T0 要看的是"最坏那一次到底多少"。
fn pct(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = (p / 100.0 * sorted.len() as f64).ceil();
    let idx = (rank as usize).saturating_sub(1).min(sorted.len() - 1);
    sorted[idx]
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_rank_hits_the_expected_entries() {
        let mut v: Vec<f64> = (1..=200).map(|i| i as f64).collect();
        v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        assert_eq!(pct(&v, 50.0), 100.0);
        assert_eq!(pct(&v, 99.0), 198.0);
        assert_eq!(pct(&v, 100.0), 200.0);
    }

    #[test]
    fn empty_sample_is_zero_not_panic() {
        assert_eq!(pct(&[], 99.0), 0.0);
    }

    #[test]
    fn single_sample() {
        assert_eq!(pct(&[7.5], 50.0), 7.5);
        assert_eq!(pct(&[7.5], 99.0), 7.5);
    }

    #[test]
    fn inner_duration_is_read_from_the_result() {
        let v = json!({ "duration_ms": 12 });
        assert_eq!(inner_duration_ms(&v), 12.0);
        // 字段缺失时给 0，而不是猜一个看起来合理的数
        assert_eq!(inner_duration_ms(&json!({})), 0.0);
    }
}
