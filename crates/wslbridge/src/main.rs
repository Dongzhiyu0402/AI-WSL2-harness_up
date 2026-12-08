//! `wslbridge` 二进制入口。
//!
//! **当前是空壳**：只为让 `cargo build -p wslbridge` 有一个能过的起点。
//! 下一步才写 fd 劫持（dup(1) → proto_fd，fd1 → fd2）、NDJSON 循环、
//! `hello` / `exec` 与 `--bench-t0`。
//!
//! 注意：这行 `println!` 是**临时**的，正是 `fd.rs` 要消掉的东西——
//! 协议流独占 fd 1（08 §X6 / 04 §1.4），日志必须走 fd 2。空壳阶段还没有 fd 劫持，
//! 所以这里先用 stdout 打一行版本，下一步随 `fd.rs` 一起删掉。

fn main() {
    println!("wslbridge {}", env!("CARGO_PKG_VERSION"));
}
