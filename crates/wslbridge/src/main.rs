//! `wslbridge` 入口：只装配，不写逻辑（08 §4：`main.rs` ≤120 行）。
//!
//! 四种运行形态：
//! - `--stdio`（默认）：协议流独占 fd 1，日志走 fd 2，NDJSON 服务。
//! - `--bench-t0`：T0 闸门，同进程连发 N 次 exec，输出一行 JSON。
//! - `--version` / `--help`：纯文本，走 stdout。
//!
//! 启动顺序很关键：**先 `claim_protocol_fd()` 再 `bootstrap()`**。反过来的话，启动期
//! 的任何一行日志都可能落进协议流（那时 fd 1 还没让给 fd 2）。

mod app;
mod bench;
mod cli;
mod fd;
mod logging;
mod mounts;
mod ops_exec;
mod ops_fs;
mod ops_fs_write;
mod ops_hello;
mod ops_route;
mod rpc;

#[cfg(test)]
mod tests_fs;

#[cfg(test)]
mod tests_fs_write;

#[cfg(test)]
mod tests_mounts;

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use cli::Args;

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    match cli::parse_args(&argv) {
        Ok(Args::Version) => print_version(),
        Ok(Args::Help) => write_stdout(cli::USAGE),
        Ok(Args::Stdio { bwrap, net }) => run_stdio(bwrap, net),
        Ok(Args::BenchT0 { n, warmup, bwrap, net }) => run_bench(n, warmup, bwrap, net),
        Err(msg) => {
            logging::line("usage_error", &msg);
            ExitCode::from(2)
        }
    }
}

fn run_stdio(bwrap: Option<PathBuf>, net: cli::NetChoice) -> ExitCode {
    let mut out = match fd::claim_protocol_fd() {
        Ok(f) => f,
        Err(e) => {
            logging::line(
                "fatal",
                &format!("cannot isolate stdout, refusing to serve: {e}"),
            );
            return ExitCode::FAILURE;
        }
    };

    let app = app::bootstrap(bwrap, net);
    match rpc::serve(&app, &mut out) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            logging::line("fatal", &format!("serve failed: {e}"));
            ExitCode::FAILURE
        }
    }
}

fn run_bench(n: usize, warmup: usize, bwrap: Option<PathBuf>, net: cli::NetChoice) -> ExitCode {
    let app = app::bootstrap(bwrap, net);
    match bench::run(&app, n, warmup) {
        Ok(text) => write_stdout(&format!("{text}\n")),
        Err(msg) => {
            logging::line("bench_failed", &msg);
            ExitCode::FAILURE
        }
    }
}

fn print_version() -> ExitCode {
    let mut text = format!("wslbridge {}\n", env!("CARGO_PKG_VERSION"));
    // L1（04 §4.7）：反作弊 feature 开启时必须在 --version 里被看见，否则它存在也无人知晓。
    // release 构建根本编不过，见 `crates/sandbox/build.rs`。
    if cfg!(feature = "_danger_unsafe_no_sandbox") {
        text.push_str("_danger_unsafe_no_sandbox\n");
    }
    write_stdout(&text)
}

fn write_stdout(text: &str) -> ExitCode {
    let mut out = std::io::stdout().lock();
    match out.write_all(text.as_bytes()).and_then(|_| out.flush()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            logging::line("stdout_write_failed", &e.to_string());
            ExitCode::FAILURE
        }
    }
}
