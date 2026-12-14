# AI-WHU

**AI-WHU**（仓库名 `AI-WSL2-harness_up`）= **AI Harness on WSL2, Harness-Upstream-agnostic**。

把 Windows 桌面 Harness 的**命令执行**与**文件读写**交给一个**与 Harness 无关的 WSL2 常驻后端**；接入方只写一份 50–150 行的翻译器。

它不是插件。插件只是把后端接进某一家 Harness 的适配器；真正干活的是「WSL2 常驻 agent + 根平面路径分流 + bubblewrap fail-closed 沙箱」这套后端。

## 先读这一段：两种情况这个项目对你没用

1. **你的项目放在 `C:\` 上。** 沙箱不挂 `/mnt`，看不见 drvfs 盘符路径。这类项目仍用 Harness 原生执行，但拿不到本项目的隔离与环境一致性。自查：对项目根调一次 `route.resolve`，`plane=="win32"` 就是这种情况。
2. **你的慢跟执行通道无关。** 若 Harness 每次工具调用都多包一层 `pwsh -NoLogo -NoProfile`，慢在包装层，去掉那层就够，不需要 Linux 后端。

## 当前状态（2026-12-14）

**可运行，有实测证据。** 约 **212 个测试**（真机全绿），4 个 crate，全部文件 ≤300 行。

| 能力 | 状态 | 实测证据 |
|---|---|---|
| 沙箱执行（bwrap + 身份断言） | ✅ | `p50 = 3.918ms` / `p99 = 6.168ms`，200 连发无一次 >80ms；A10 属主往返 1000→1000 未提权 |
| 文件只读（`fs.read` / `fs.list`） | ✅ | 切片、编码、截断确定性、不跟随符号链接 |
| 文件原子写（`fs.write` atomic） | ✅ | temp+rename、`expect_etag` 乐观并发、严格 base64 |
| 路径分流（`route.resolve`） | ✅ | `/mnt/<盘符>` → win32；UNC；`..` 穿出拒绝 |
| DNS（`/etc` 三例外） | ✅ | `--net shared` 下 `getent hosts example.com` 返回地址 |
| 联网 + TLS | ✅ | 沙箱内连 crates.io，证书链验证通过 |
| **装依赖** | ✅ | 沙箱内 `cargo fetch` 退出 0，拉下 `libc v0.2.169`，写出 `Cargo.lock` |

**关于性能数字，先说清口径**：`3.918ms` 是 `/etc` 改为逐项 bind 之后的值；此前整目录 bind 时是 `2.507ms`。
多出的 **1.411ms 是 18 个 mount 的确定成本（每项约 78µs）**，换来 DNS 可用。**不要引用 2.5ms。**

对照（空载荷 p50，同一台机器）：

| 路径 | p50 | 相对本后端 |
|---|--:|---|
| A 现状（包装器 → 工具） | 152.5 ms | 慢 38.9 倍 |
| B 直连 CreateProcess | 16.5 ms | 慢 4.2 倍 |
| C 走 WSL（每次新建连接） | 75.4 ms | 慢 19.2 倍 |
| **D 本后端（常驻）** | **3.918 ms** | 基准 |

结论一句话：**M0 测到的 75ms 里绝大部分是 `wsl.exe` 冷启动，常驻连接是必需品而不是优化项。**

## 产品边界（由实测确定，不是偏好）

- **进 Linux 的应该是 IO/搜索/构建类操作**，不是所有工具调用。全量搬只会让短命令变慢（短命令 C/B 1.67–2.13）。
- **常驻连接是必要条件**：每次调用重付 75ms，等于判所有短命令死刑。
- **`/tmp` 不能放跨调用状态**：WSL 会在两次调用之间关掉发行版，`/tmp` 是 tmpfs。

价值主张：**隔离 + 环境一致性（PATH/nvm/cargo/pyenv 原样生效）+ 跨 Harness 复用同一后端 + IO 密集任务在 ext4 上的实测收益**。

## 快速开始

需要：Windows 10/11 + WSL2、一个 glibc 发行版（当前测试机 Ubuntu-24.04）、发行版内 Rust 工具链、`bubblewrap`。

```powershell
# 构建（在发行版里，不要在 Windows 侧）
wsl -d Ubuntu-24.04 -- bash -lc "cd /path/to/AI-WHU && cargo build --release -p wslbridge"

# 全部测试
wsl -d Ubuntu-24.04 -- bash -lc "cd /path/to/AI-WHU && cargo test --workspace"
```

协议是 stdio 上的 NDJSON（fd 1 只走帧，日志走 fd 2）。一次调用：

```powershell
echo '{"jsonrpc":"2.0","id":1,"method":"exec","params":{"argv":["true"]}}' | ./target/release/wslbridge --stdio
```

Steady-state 基准：

```powershell
./target/release/wslbridge --bench-t0 --n 200
```

## 验证脚本（每条都自带判定表）

| 脚本 | 验什么 |
|---|---|
| `scripts/perf/verify-t0.sh` | 沙箱是否真建起来、计时是否随工作量、非 0 退出是否被误当错误 |
| `scripts/perf/verify-net-dns.sh` | `isolated` 应失败 / `shared` 应解析 / `--net` 拼错必须报错 |
| `scripts/perf/verify-realworld.sh` | TCP / TLS / 工具链可见性三层递进 |
| `scripts/perf/verify-cargo-fetch.sh` | **沙箱内真拉一个依赖**；不给 `mounts` 时 `cargo` 必须不可见（反例对照） |

## 挂载与安全边界

- **默认只挂 `cwd`。** 工具链装在 `$HOME` 时沙箱内看不见——这是刻意的。要用 `exec.mounts` **显式**挂载：
  `{"src":"/home/USER/.cargo","mode":"rw"}`。默认 `ro`，写权限要显式要。
- 三条校验：`src` 必须过 allowlist；`dst` 只许落在 `$HOME` 之下（否则 `dst:/etc/ssl` 能伪造系统文件）；`dst` 禁 `..` 与 `/`。
- **本工具不判断被执行内容本身是否安全**；沙箱限制它能碰到什么，不审查它做了什么。
- 默认 `net=isolated`（无网络接口）；装依赖必须显式 `--net shared`，此时数据可外发，后端会写 `net_shared` 审计日志。
- 已知残留风险见 `docs/04-技术方案-SPEC.md` §4.7：默认允许 `$HOME` 读写，未列入 deny 的凭据可读；MVP 不上 seccomp。多租户共享后端前必须改配置。

## 目录

```
crates/proto      协议地基：信封、19 个错误码、Method 枚举、JSON 深度 64
crates/sandbox    沙箱 argv 构造：逐目录 bind、/etc tmpfs 清单、显式挂载
crates/execops    执行：bwrap 三级解析、spawn/超时/进程组、身份断言、状态目录、base64
crates/wslbridge  后端二进制：fd 劫持、NDJSON 循环、hello/exec/route/fs.*、bench
docs/             需求、技术 Spec、测试与门禁、目录骨架、适配层矩阵
DECISIONS.md      决策台账（每条带理由与被否方案）
PROJECT_STATE.md  当前进度、已知限制、下一步
```

## 许可

Apache-2.0，见 [`LICENSE`](LICENSE)。
