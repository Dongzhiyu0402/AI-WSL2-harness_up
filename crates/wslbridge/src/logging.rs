//! 日志：NDJSON 一行一条，写 **fd 2**（04 §1.4 / 08 的 OBS）。
//!
//! 为什么不直接用 `eprintln!`：① 门禁 E20 把裸 `println!/eprintln!` 视为调试残留，
//! 无法区分"日志"与"忘了删的调试"；② 结构化日志要的是 JSON，不是拼接字符串。
//!
//! 为什么不用 `tracing`：T0 只需要"出事时有据可查"，引一个框架会把编译时间与依赖面
//! 都拉大；等真的要看 span/关联 ID 时再上（那时也才有 emitter 需求）。

use std::io::Write;

/// 写一条日志。字段固定为 `ev` + `msg`，因为它们覆盖了 T0 的全部诊断需求；
/// 需要更多字段时再加参数，而不是先留一个 `Value` 参数让调用方随便塞。
pub fn line(ev: &str, msg: &str) {
    let payload = serde_json::json!({ "ev": ev, "msg": msg }).to_string();
    let mut bytes = payload.into_bytes();
    bytes.push(b'\n');

    // 写 fd 2 失败时**没有更低的报错层**——日志是诊断链的终点，无处再上报。
    // 这不是"吞异常"，是本层已经到底了。
    // WB12-OK: 日志终点的返回值刻意忽略；E06 同理。
    let _ = std::io::stderr().write_all(&bytes);
}
