//! 命令行解析。从 `main.rs` 拆出来只为满足 08 §4 的「`main.rs` ≤120 行」，
//! 逻辑上仍属于入口层：不碰 IO、不碰状态。
//!
//! 手写而不引 `clap`：四条子命令、六个参数，引一个依赖换来的只是更长的编译时间。
//! 更重要的是——**未知参数必须报错而不是忽略**，这条手写比配库更容易说清。

use std::path::PathBuf;

/// 网络模式（04 §4.2）。**默认 isolated**：安全默认值错了可以放松，反过来不行。
///
/// T1 没有 `session.open`，所以先用进程级参数代替它；接入会话后这个参数应当消失，
/// 否则会出现"进程一个值、会话一个值"的两套真相。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetChoice {
    Isolated,
    Shared,
}

/// 测试用  需要 （与  同一个原因：失败时要能打印
/// "我实际拿到的是什么"）。
#[derive(Debug)]
pub enum Args {
    Version,
    Help,
    Stdio {
        bwrap: Option<PathBuf>,
        net: NetChoice,
    },
    BenchT0 {
        n: usize,
        warmup: usize,
        bwrap: Option<PathBuf>,
        net: NetChoice,
    },
}

pub const USAGE: &str = "\
wslbridge — stdio JSON-RPC backend (proto wslbridge/1)

usage:
  wslbridge --stdio [--bwrap PATH] [--net isolated|shared]
      serve NDJSON on stdin/stdout; fd 1 carries frames only, logs go to fd 2
      --net shared 让沙箱能联网（装依赖需要它），默认 isolated
  wslbridge --bench-t0 [--n N] [--warmup W] [--bwrap PATH] [--net isolated|shared]
      measure steady-state exec in one process (default n=200, warmup=5)
  wslbridge --version | --help
";

pub fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut bwrap: Option<PathBuf> = None;
    let mut bench = false;
    let mut n: usize = 200;
    let mut warmup: usize = 5;
    let mut net = NetChoice::Isolated;
    let mut i = 0usize;

    while i < args.len() {
        match args[i].as_str() {
            "--stdio" => {}
            "--bench-t0" => bench = true,
            "--version" | "-V" => return Ok(Args::Version),
            "--help" | "-h" => return Ok(Args::Help),
            "--bwrap" => bwrap = Some(PathBuf::from(next_value(args, &mut i, "--bwrap")?)),
            "--n" => n = parse_usize(&next_value(args, &mut i, "--n")?, "--n")?,
            "--warmup" => warmup = parse_usize(&next_value(args, &mut i, "--warmup")?, "--warmup")?,
            "--net" => net = parse_net(&next_value(args, &mut i, "--net")?)?,
            other => return Err(format!("unknown argument: {other}")),
        }
        i += 1;
    }

    Ok(if bench {
        Args::BenchT0 {
            n,
            warmup,
            bwrap,
            net,
        }
    } else {
        Args::Stdio { bwrap, net }
    })
}

fn next_value(args: &[String], i: &mut usize, flag: &str) -> Result<String, String> {
    *i += 1;
    args.get(*i)
        .cloned()
        .ok_or_else(|| format!("{flag} needs a value"))
}

fn parse_net(raw: &str) -> Result<NetChoice, String> {
    match raw {
        "isolated" => Ok(NetChoice::Isolated),
        "shared" => Ok(NetChoice::Shared),
        other => Err(format!(
            "--net accepts isolated|shared, got `{other}`（写错不许默认，否则会静默放开网络）"
        )),
    }
}

fn parse_usize(raw: &str, flag: &str) -> Result<usize, String> {
    raw.parse::<usize>().map_err(|e| format!("{flag}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn defaults_to_stdio_with_nothing() {
        assert!(matches!(
            parse_args(&args(&[])),
            Ok(Args::Stdio { bwrap: None, net: NetChoice::Isolated })
        ));
    }

    #[test]
    fn bench_defaults_are_n200_warmup5() {
        match parse_args(&args(&["--bench-t0"])) {
            Ok(Args::BenchT0 {
                n, warmup, bwrap, ..
            }) => {
                assert_eq!(n, 200);
                assert_eq!(warmup, 5);
                assert!(bwrap.is_none());
            }
            _ => panic!("expected BenchT0"),
        }
    }

    #[test]
    fn bwrap_path_is_carried() {
        match parse_args(&args(&["--stdio", "--bwrap", "/opt/bwrap"])) {
            Ok(Args::Stdio { bwrap, .. }) => {
                assert_eq!(bwrap, Some(PathBuf::from("/opt/bwrap")));
            }
            _ => panic!("expected Stdio"),
        }
    }

    #[test]
    fn unknown_flag_is_an_error_not_ignored() {
        // 注意这里刻意**不用**任何像"关闭沙箱"的参数名做样例：门禁 W01 会 grep 那些字面量，
        // 用例里出现它们会被当成逃生开关（这正是"防御性测试被当成违规代码"的坑）。
        assert!(parse_args(&args(&["--definitely-unknown"])).is_err());
    }

    #[test]
    fn missing_value_is_an_error() {
        assert!(parse_args(&args(&["--n"])).is_err());
        assert!(parse_args(&args(&["--bwrap"])).is_err());
    }

    #[test]
    fn net_defaults_to_isolated_and_shared_is_explicit() {
        assert!(matches!(
            parse_args(&args(&["--stdio"])),
            Ok(Args::Stdio {
                net: NetChoice::Isolated,
                ..
            })
        ));
        assert!(matches!(
            parse_args(&args(&["--stdio", "--net", "shared"])),
            Ok(Args::Stdio {
                net: NetChoice::Shared,
                ..
            })
        ));
    }

    #[test]
    fn typo_in_net_must_not_silently_default() {
        // 拼错若被"容错"成默认值，会让本该放开网络的人以为放开了，或反过来静默放开。
        let e = parse_args(&args(&["--stdio", "--net", "share"])).expect_err("拼错必须报错");
        assert!(e.contains("isolated|shared"), "{e}");
    }

    #[test]
    fn non_numeric_n_is_an_error() {
        assert!(parse_args(&args(&["--bench-t0", "--n", "abc"])).is_err());
    }
}
