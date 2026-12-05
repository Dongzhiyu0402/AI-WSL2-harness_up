# SPEC.md — 技术规格入口

> 本文件是入口指针。完整技术契约在 [`docs/04-技术方案-SPEC.md`](docs/04-技术方案-SPEC.md)。
> 本文件只放「不看全文也必须知道」的约束，避免读者从错误的前提出发。

## 1 进程拓扑（一句话）

Windows 桌面 Harness →（薄适配器）→ stdio JSON-RPC 或 Unix socket → 发行版内后端进程 → bwrap 子进程。

后端**不做 daemon**：连接即会话域，stdio 断则清场退进程（DECISIONS D19）。

## 2 op 契约（五个）

| op | 语义 | 关键约束 |
|---|---|---|
| `exec` | 在发行版登录 shell 里执行 argv | 必须经常驻 agent；agent 缺失才降级 `wsl.exe -lc`，且降级状态要在结果里标出 |
| `fs.read` | 读真实 Linux 文件 | ≤64KiB 内联；更大走分片/stream，不二次落盘 |
| `fs.write` | 写真实 Linux 文件 | 命中 deny 清单必须返回明确错误码，不许静默当文件不存在 |
| `fs.list` | 列目录 | 不得穿越白名单；`..` 与符号链接都要判 |
| `route.resolve` | 判定路径属于哪个平面 | 盘符 / UNC（`\\wsl.localhost\` 与 `\\wsl$\` 两种）/ 相对路径 / 符号链接，各有判定规则 |

错误码 18 个由架构师唯一签发（DECISIONS D16），见 `docs/04` §2.7.1。

## 3 沙箱（不可协商的四条）

1. 缺 bwrap → `SANDBOX_UNAVAILABLE`，**且必须证明没有任何子进程被执行**（不只看返回码）。
2. bwrap 启动失败 → 同上。这是比「缺失」更常见的形态（userns 被禁、SELinux 拦截），长得像业务错误，最易被放过。
3. `/mnt` 完全不挂；`/init` 不挂；清 `WSL_INTEROP` 且 `/run` 为 tmpfs。三者独立生效，任何一条被破坏都要能被探针发现。
4. argv 里**不许出现 `--unshare-all` 或任何 `-try` 变体**——`--unshare-all` 含两个 `-try`，失败时静默继续且退出码 0（DECISIONS D18）。

## 4 承诺边界

| 承诺 | 不承诺 |
|---|---|
| 接入一个新 Harness 不需要重写后端 | 任何 Harness 零改动接入 |
| 缺 bwrap 必失败、不裸跑 | 沙箱内文件可信（`\\wsl$` 反写拦不住，见 D13） |
| 写读字节一致 | 收益幅度（M0 未测，不宣称提速，见 D14） |

## 5 状态

设计阶段。`docs/04` 已定稿待评审；无后端代码。M0 量测通过后才进 M1。
