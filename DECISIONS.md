# DECISIONS.md — 决策台账

> 每条决策必须可追溯到「谁定的、什么时候定的、为什么」。待决策项必须带推荐项，否则无法拍板。
> 本文件由交付总监维护，成员不得直接改「已定」区。决策一旦进「已定」区，改动必须写进「修订记录」。

## 已定（D 编号，锁定）

### 方向层（D01–D10）

| 编号 | 决策 | 结论 | 定于 | 提出人 |
|---|---|---|---|---|
| D01 | 项目定位 | 不是再写一个 Harness 插件，而是把「WSL2 执行后端 + bubblewrap 隔离」抽成跨 Harness 的独立服务，各 Harness 只写薄适配器 | 2026-12-05 | 用户 |
| D02 | 后端实现语言 | Rust（单静态二进制、无运行时依赖、冷启动低、跨 6 发行版分发成本最低） | 2026-12-05 | 用户 |
| D03 | MVP 能力边界 | exec + fs(read/write/list) + 根平面路由 + bubblewrap fail-closed；GUI 终端、目录选择器推迟到 v0.2 | 2026-12-05 | 用户 |
| D04 | 对外协议 | stdio JSON-RPC 为主 + Unix socket 可选，双通道共用同一份 op 定义 | 2026-12-05 | 用户 |
| D05 | 仓库与许可 | 单仓 monorepo，Apache-2.0 | 2026-12-05 | 用户 |
| D06 | 适配顺序 | WorkBuddy → 国内其他 Harness（qoder 等）→ Codex | 2026-12-05 | 用户 |
| D07 | 会话所有权 | 后端自己管会话，不假设调用方有会话（覆盖无会话 MCP、每 prompt 一进程、长连接状态机、IDE 宿主四类） | 2026-12-05 | 用户 |
| D08 | 沙箱强度 | fail-closed：缺 bwrap / bwrap 启动失败 / 逃逸断言不通过，三者任一即拒绝执行，不降级裸跑 | 2026-12-05 | 用户 |
| D09 | interop 策略 | 关闭 WSL interop（/mnt 不挂、/init 不挂、清 WSL_INTEROP 且 /run 为 tmpfs），代价是发行版内不能调 Windows 程序 | 2026-12-05 | 用户 |
| D10 | 量测先行 | M0 必须先判定「Windows 慢」的主因；判定为主因则本项目降级为一行插件并停止 | 2026-12-05 | 用户 |

### 契约层（D11–D21，Phase 1 定案）

| 编号 | 决策 | 结论 | 依据 |
|---|---|---|---|
| D11 | Windows 侧 bridge 进程 | 不单独做常驻 bridge；由 M0-E4 实验自动判定是否需要（若实测证明 `wsl.exe` 每次转发的冷启动是主要开销，再补 bridge，届时须重新拍板） | 架构师；PM 原 P04 |
| D12 | 沙箱内 $HOME 绑定 | **A 案**：`roots=[{$HOME, rw}]` + deny 敏感子目录。首版 deny 清单：`~/.ssh`、`~/.aws`、`~/.config/gh`、`~/.netrc`、`~/.docker/config.json`、`~/.kube`、`~/.npmrc`、`~/.gnupg`。三条前置：首次运行必须打印「哪些目录被拒」；命中 deny 必须返回明确错误码、不许静默当文件不存在；共用机器或处理生产凭据时必须改 `roots=[]` | 用户拍板；代价是未列入 deny 的凭据仍可读，此为已知残留风险 |
| D13 | interop 默认姿态 | **默认关 + 显式 opt-out**；opt-out 时响应必须带 `degraded` 标记，且文档不得宣称「沙箱完整」。另：`\\wsl$` 反向写入不可拦（对全盘可达），因此**任何文档/文案不得写「沙箱内文件可信」**；执行跨边界写入的内容必须显式 `allow_untrusted` | 用户拍板 + QA S04 |
| D14 | 止损阈值的时点 | 阈值**不现在锁定**，但 M0 结束当天必须写进 README；M0 期间 README 只能写「收益未经测量，不对外宣称提速」。阈值在 M0 定稿后不许事后修改，要改必须附实测数据 | 用户选择；此条同时收紧 D10 |
| D15 | 仓库 | GitHub `Dongzhiyu0402/wslbridge`，public，Apache-2.0 | 用户拍板 |
| D16 | 错误码签发权 | 架构师是唯一签发人，共 18 个码（见 04 §2.7.1）。QA 的 16 个细分一律落 `data.reason`；`CASE_COLLISION` 不实现（后端不处理 win32 平面）；`TIMEOUT` 只表示「产不出结果」，超时改用结果字段 `timed_out` | 架构师裁定，我采纳 |
| D17 | 大文件传输 | 不采用「零拷贝」表述；目标改为**常数内存 + 不二次落盘**：≤64KiB 内联、≤8MiB 单帧、>8MiB 分片/stream，峰值内存 ≤11MiB | 架构师 |
| D18 | bwrap 开关强度 | **禁止 `--unshare-all` 与任何 `-try` 变体**（`--unshare-all` 含 `--unshare-user-try`/`--unshare-cgroup-try`，失败静默继续且退出码 0）。argv 必须逐项硬开关；门禁 W03 grep 命中即 FAIL，参数表用快照锁定 | 架构师（会静默让 D08 失效） |
| D19 | 进程拓扑 | **连接即会话域**：后端不做 systemd daemon，stdio 连接断 = 会话清场 = 进程退出。代价是每次 Harness 启动付一次冷启动，这是 M0 首要测量对象 | 架构师 |
| D20 | M2 是否可以降级 | **允许**：若 M0 探明 WorkBuddy 只能挂 hook、不能替换执行器，M2 退出条件降级为「独立 CLI 可用 + 一家 hook 胶水」，不得为此去 hack 宿主 | 我裁范围（PM P05）；理由：后端价值不依赖任何一家扩展点的形状 |
| D21 | `/mnt` 处理 | `/mnt/<drive>` **只读 bind 方案被否决**（`execve` 只需读 + 执行位，ro-bind 防不了，等于制造假安全感）；正确做法是 `/mnt` 完全不挂 | 架构师否决 PM 原方案，PM 已撤回留痕 |
| D22 | Rust 工具链版本 | 统一用 rustup 装 **1.83.0**（`--profile minimal`），**不用 `apt install rustc`**：Ubuntu 源版本偏旧且不受 `rust-toolchain.toml` 控制。M1 结束时改由 `rust-toolchain.toml` 固定 | 我裁；架构师原提 1.78.0，统一到 1.83.0，文档与脚本以此为准 |
| D23 | opt-out 的风险等级 | interop opt-out 时，K1（无 seccomp）从「可接受」**升为「不可接受」**：默认模式沙箱内看不见 Windows 面，opt-out 后 Windows 用户态整个可见，逃逸面从「内核 0day」扩到「任意 Windows 二进制」。README 必须直说这一句，不能只写在 spec 里 | 架构师；采纳 |
| D24 | 容器替代真机 | **不接受**容器替代 WSL 真机验证 A5：容器内的 binfmt 注册形态、AppArmor profile、`/init`、nested userns 与 WSL 无对应关系，测了等于没测。支持矩阵如实写「仅 Ubuntu-24.04 已验证」，**禁止写「支持主流发行版」** | 架构师；采纳 |

## 待决策（等用户拍板，每条带推荐项）

| 编号 | 问题 | 选项 | 推荐 | 不定的后果 |
|---|---|---|---|---|
| P02 | 是否提供一键安装脚本 | 提供 install.sh + install.ps1 / 只发二进制 | 提供（M2） | 影响试用转化，不影响技术可行性 |
| P03 | qoder 等国内 Harness 扩展点的探明责任 | 用户提供文档与内测资格 / 我方逆向探明 | 用户提供 | 适配层矩阵对应行只能标「待探明」，M2 无法排期 |
| P09 | 网络默认模式 | isolated + 失败时可 `net:shared` 重开（推荐）/ 默认 shared | isolated | 可在 M1 内定，不占本轮决策预算 |
| **P10（一号风险）** | Ubuntu 24.04 默认 `kernel.apparmor_restrict_unprivileged_userns=1`，非特权 userns 可能被 AppArmor 拒绝，导致 bwrap 起不来 | ① 给 wslbridge 二进制发含 `userns,` 规则的 AppArmor profile（推荐：最小攻击面、只影响本程序）／② `sysctl -w ...=0`（全局降级、需 root、影响整机）／③ setuid bwrap（需 uidmap + setuid 位，攻击面最大） | ① | 若成立且不选，M1 的沙箱部分在这台机器上不成立，整个 D08 fail-closed 方案要回头重议 |

## 已撤回 / 被否决（留痕，不删除）

| 原提议 | 提议人 | 处置 | 原因 |
|---|---|---|---|
| `/mnt/<drive>` 只读 bind | 许清楚 | 撤回 | `execve` 只需读 + 执行位，ro-bind 拦不住执行，制造假安全感 → 改为 `/mnt` 完全不挂（D21） |
| 复用 `case collision` 错误码 | 严过关 | 不实现 | 后端不处理 win32 平面（D16） |
| 「沙箱内文件可信」作为承诺 | 许清楚 | 禁止表述 | `\\wsl$` 对全盘可达，路径权限拦不住反写（D13） |
| 默认开启 interop（P07） | 许清楚 | 撤回提问 | D09 已锁定，重复提问浪费决策预算 |

## 修订记录

- 2026-12-05 初版：D01–D10 锁定。
- 2026-12-05 Phase 1 定案：新增 D11–D21；撤回 4 条；新增待决策 P02/P03/P09。
