//! NDJSON over stdio：读帧 → 分发 → 写帧（04 §1.4 / §2.1）。
//!
//! 四条行为写死在这里，因为它们都是"单测过不了但线上会炸"的类型：
//! 1. **空行跳过**，不回响应（不是错误）。
//! 2. **无 `id` 的通知不回响应**（JSON-RPC 2.0），但**不关连接**。
//! 3. **坏帧回错误后继续服务**：`PAYLOAD_TOO_LARGE` / `PARSE_ERROR` 之后必须能继续读，
//!    否则一次畸形输入就把整个会话打死（04 §1.4「丢弃该帧继续服务」）。
//! 4. **只有 `PROTOCOL_VERSION_MISMATCH` 主动关连接**：协议不同版本的 op 语义可能相反，
//!    硬跑比不跑更危险（04 §2.1）。

use std::fs::File;
use std::io::{BufRead, BufReader, ErrorKind, Write};

use serde_json::Value;

use proto::envelope::{self, Frame};
use proto::{ErrorCode, ErrorData, Method, Reason};

use crate::app::App;
use crate::{ops_exec, ops_fs, ops_fs_write, ops_hello, ops_route};

/// 一次读帧的结果。`TooLarge` 是**独立的一种**，不是错误：
/// 它要回一个 `PAYLOAD_TOO_LARGE` 然后继续服务。
enum ReadOutcome {
    Line(String),
    TooLarge,
    /// 帧里出现了非 UTF-8 字节。**不能**用 `from_utf8_lossy` 糊过去：
    /// 若非法字节落在字符串内部，替换成 U+FFFD 之后 JSON 仍然合法，
    /// 于是"悄悄改坏调用方的数据"——那正是 04 §2.3 禁止的那类静默替换。
    InvalidUtf8,
}

/// 服务循环。返回 `Ok(())` 表示对端关闭（正常收尾），`Err` 是读写出错。
pub fn serve(app: &App, out: &mut File) -> std::io::Result<()> {
    let stdin = std::io::stdin();
    let mut reader = BufReader::new(stdin.lock());

    loop {
        let outcome = match read_frame(&mut reader, proto::MAX_FRAME_BYTES)? {
            None => return Ok(()),
            Some(o) => o,
        };

        let (response, close) = match outcome {
            ReadOutcome::TooLarge => (
                Some(envelope::error_response(
                    None,
                    &ErrorData::new(ErrorCode::PayloadTooLarge).reason(Reason::Frame),
                )),
                false,
            ),
            ReadOutcome::InvalidUtf8 => (
                Some(envelope::error_response(
                    None,
                    &ErrorData::new(ErrorCode::ParseError)
                        .message("frame is not valid UTF-8 (JSON must be UTF-8)"),
                )),
                false,
            ),
            ReadOutcome::Line(line) => handle_line(app, &line),
        };

        if let Some(text) = response {
            write_frame(out, &text)?;
        }
        if close {
            return Ok(());
        }
    }
}

/// 处理一行。返回 `(要写回的响应, 是否关闭连接)`。
fn handle_line(app: &App, line: &str) -> (Option<String>, bool) {
    let frame = match envelope::parse_line(line) {
        None => return (None, false), // 空行：跳过
        Some(f) => f,
    };

    match frame {
        // 客户端发来的通知（如 `$/cancelRequest`）：不回响应，也不断连。
        Frame::Notification { .. } => (None, false),
        Frame::Invalid { id, err } => {
            let close = is_fatal(&err);
            (Some(envelope::error_response(id.as_ref(), &err)), close)
        }
        Frame::Call { id, method, params } => match dispatch(app, &method, &params) {
            Ok(value) => (Some(envelope::result_response(&id, value)), false),
            Err(err) => {
                let close = is_fatal(&err);
                (
                    Some(envelope::error_response(Some(&id), err.as_ref())),
                    close,
                )
            }
        },
    }
}

/// 方法分发。**未实现的 op 一律 `METHOD_NOT_FOUND`，不许假成功**（WB14）。
fn dispatch(app: &App, method: &str, params: &Value) -> Result<Value, Box<ErrorData>> {
    match Method::parse(method).filter(|m| m.implemented()) {
        Some(Method::Hello) => ops_hello::handle(app, params),
        Some(Method::Exec) => ops_exec::handle(app, params),
        Some(Method::RouteResolve) => ops_route::handle(app, params),
        Some(Method::FsRead) => ops_fs::read(app, params),
        Some(Method::FsList) => ops_fs::list(app, params),
        Some(Method::FsWrite) => ops_fs_write::write(app, params),
        // 不存在的 method 与「还没实现」都走这条，`method_not_found` 内部用
        // `reason` 区分两者，并把收到的原字符串放进 `detail.field`。
        _ => Err(Box::new(proto::method_not_found(method))),
    }
}

/// 只有协议主版本不符要断连（04 §2.1）。其余错误写完响应继续服务。
fn is_fatal(err: &ErrorData) -> bool {
    err.err == ErrorCode::ProtocolVersionMismatch.err()
}

fn write_frame(out: &mut File, text: &str) -> std::io::Result<()> {
    out.write_all(text.as_bytes())?;
    out.write_all(b"\n")?;
    // 必须逐帧 flush：客户端在等这一条响应，攒批等于让 T0 测出假的 p50。
    out.flush()
}

/// 按 `\n` 切一帧，最多保留 `cap` 字节；超限**继续读到行尾**并标记 `TooLarge`。
///
/// 为什么不用 `read_line`：它没有上限，一个 2 GiB 的"行"会直接吃光内存。
/// 为什么超限后还要读完：半截帧留在缓冲里，下一轮就会把后半截当成一个新帧去解析。
fn read_frame<R: BufRead>(reader: &mut R, cap: usize) -> std::io::Result<Option<ReadOutcome>> {
    let mut buf: Vec<u8> = Vec::new();
    let mut oversized = false;
    let mut saw_any = false;

    loop {
        let available = match reader.fill_buf() {
            Ok(b) => b,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };

        if available.is_empty() {
            // EOF：缓冲区里还剩半行（无结尾换行）也要交出去，否则最后一条请求会丢。
            if !saw_any && buf.is_empty() {
                return Ok(None);
            }
            return Ok(Some(finish(buf, oversized)));
        }

        saw_any = true;

        match available.iter().position(|&b| b == b'\n') {
            Some(idx) => {
                if !oversized {
                    if buf.len() + idx > cap {
                        oversized = true;
                    } else {
                        buf.extend_from_slice(&available[..idx]);
                    }
                }
                let consumed = idx + 1;
                reader.consume(consumed);
                return Ok(Some(finish(buf, oversized)));
            }
            None => {
                let len = available.len();
                if !oversized {
                    if buf.len() + len > cap {
                        oversized = true;
                    } else {
                        buf.extend_from_slice(available);
                    }
                }
                reader.consume(len);
            }
        }
    }
}

/// 收尾：超限优先报 `TooLarge`，否则按 UTF-8 严格解码（不做 lossy 替换）。
fn finish(buf: Vec<u8>, oversized: bool) -> ReadOutcome {
    if oversized {
        return ReadOutcome::TooLarge;
    }
    match String::from_utf8(buf) {
        Ok(text) => ReadOutcome::Line(text),
        Err(_) => ReadOutcome::InvalidUtf8,
    }
}
