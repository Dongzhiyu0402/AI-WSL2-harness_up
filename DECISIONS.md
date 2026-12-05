# DECISIONS.md — 决策台账

> 每条决策必须可追溯到「谁定的、什么时候定的、为什么」。待决策项必须带推荐项，否则无法拍板。
> 本文件由交付总监维护，成员不得直接改「已定」区。决策一旦进「已定」区，改动必须写进「修订记录」。
> **编号纪律（D26）**：`D` = 已定决策、`P` = 待决策、`PRB-` = 真机探针。三套前缀不许互借。
> **排序**：已定区按编号升序，不按议题分组——按号找比按议题找快。

## 已定（D 编号，锁定）

| 编号 | 决策 | 结论 | 依据 |
|---|---|---|---|
| D01 | 项目定位 | 不是再写一个 Harness 插件，而是把「WSL2 执行后端 + bubblewrap 隔离」抽成跨 Harness 的独立服务，各 Harness 只写薄适配器 | 用户 |
| D02 | 后端实现语言 | Rust（单静态二进制、无运行时依赖、冷启动低、跨发行版分发成本最低） | 用户拍板 |
| D03 | MVP 能力边界 | exec + fs(read/write/list) + 根平面路由 + bubblewrap fail-closed；GUI 终端、目录选择器推迟到 v0.2 | 用户拍板 |
| D04 | 对外协议 | stdio JSON-RPC 为主 + Unix socket 可选，双通道共用同一份 op 定义 | 用户拍板 |
| D05 | 仓库与许可 | 单仓 monorepo，Apache-2.0 | 用户拍板 |
| D06 | 适配顺序 | WorkBuddy → 国内其他 Harness（qoder 等）→ Codex | 用户 |
| D07 | 会话所有权 | 后端自己管会话，不假设调用方有会话（覆盖无会话 MCP、每 prompt 一进程、长连接状态机、IDE 宿主四类） | 用户判断 |
| D08 | 沙箱强度 | fail-closed：缺 bwrap / bwrap 启动失败 / 逃逸断言不通过，三者任一即拒绝执行，不降级裸跑 | 用户判断 |
| D09 | interop 策略 | 关闭 WSL interop（/mnt 不挂、/init 不挂、清 WSL_INTEROP 且 /run 为 tmpfs），代价是发行版内不能调 Windows 程序 | 用户 |
| D10 | 量测先行 | M0 必须先判定「Windows 慢」的主因；判定为主因则本项目降级为一行插件并停止 | 用户 |
| D11 | Windows 侧 bridge 进程 | **MVP 不做常驻 bridge**；由 M0-E4 的 `Δ_net` 实测判定。若实测显示每次转发的冷启动是主要开销，**回用户重新拍板，不自动开启** | 架构师；PM 原 P04 |
| D12 | 沙箱内 $HOME 绑定 | **A 案**：`roots=[{$HOME, rw}]` + deny 敏感子目录。首版 deny 清单：`~/.ssh`、`~/.aws`、`~/.config/gh`、`~/.netrc`、`~/.docker/config.json`、`~/.kube`、`~/.npmrc`、`~/.gnupg`。三条前置：首次运行必须打印「哪些目录被拒」；命中 deny 必须返回明确错误码、不许静默当文件不存在；共用机器或处理生产凭据时必须改 `roots=[]` | 用户拍板；代价：未列入 deny 的凭据仍可读，此为已知残留风险 |
| D13 | interop 默认姿态 | **默认关 + 显式 opt-out**；opt-out 时响应必须带 `degraded` 标记，且文档不得宣称「沙箱完整」。**修订**：不要求「对跨边界写入的内容默认拒执行」——产品核心用法是「agent 写代码然后执行它」，默认拒会让第一天不可用。改为承诺边界（04 §7.0 保证/不保证两栏）+ 文案门禁 W05 执行 | 用户拍板 + QA S04；后经架构师论证修订（见修订记录） |
| D14 | 止损阈值的时点 | 阈值**不现在锁定**，但 M0 结束当天必须写进 README；M0 期间 README 只能写「收益未经测量，不对外宣称提速」。定稿后不许事后修改，要改必须附实测数据 | 用户选择；同时收紧 D10 |
| D15 | 仓库 | GitHub `Dongzhiyu0402/wslbridge`，public，Apache-2.0 | 用户拍板 |
| D16 | 错误码签发权 | 架构师是唯一签发人，共 18 个码（04 §2.7.1）。QA 的细分一律落 `data.reason`；`CASE_COLLISION` 不实现（后端不处理 win32 平面）；`TIMEOUT` 只表示「产不出结果」，超时改用结果字段 `timed_out` | 架构师裁定，采纳 |
| D17 | 大文件传输 | 不采用「零拷贝」表述；目标改为**常数内存 + 不二次落盘**：≤64KiB 内联、≤8MiB 单帧、>8MiB 分片/stream，峰值内存 ≤11MiB | 架构师 |
| D18 | bwrap 开关强度 | **禁止 `--unshare-all` 与任何 `-try` 变体**（`--unshare-all` 含 `--unshare-user-try`/`--unshare-cgroup-try`，失败静默继续且退出码 0）。argv 必须逐项硬开关；门禁 W03 grep 命中即 FAIL，参数表用快照锁定 | 架构师（会静默让 D08 失效） |
| D19 | 进程拓扑 | **连接即会话域**：后端不做 systemd daemon，stdio 连接断 = 会话清场 = 进程退出。代价是每次 Harness 启动付一次冷启动，M0 首要测量对象 | 架构师 |
| D20 | M2 是否可以降级 | **允许**：若 M0 探明 WorkBuddy 只能挂 hook、不能替换执行器，M2 退出条件降级为「独立 CLI 可用 + 一家 hook 胶水」，不得为此去 hack 宿主 | 我裁范围（PM 原 P05） |
| D21 | `/mnt` 处理 | `/mnt/<drive>` **只读 bind 方案被否决**（`execve` 只需读 + 执行位，ro-bind 防不了，等于制造假安全感）；正确做法是 `/mnt` 完全不挂 | 架构师否决 PM 原方案，PM 已撤回留痕 |
| D22 | Rust 工具链版本 | rustup 装 **1.83.0**（`--profile minimal`），**不用 `apt install rustc`**：源版本偏旧且不受 `rust-toolchain.toml` 控制。M1 结束时改由 `rust-toolchain.toml` 固定 | 我裁；架构师原提 1.78.0，统一到 1.83.0 |
| D23 | opt-out 的风险等级 | interop opt-out 时，K1（无 seccomp）从「可接受」**升为「不可接受」**：默认模式沙箱内看不见 Windows 面；opt-out 后 Windows 用户态整个可见，逃逸面从「内核 0day」扩到「任意 Windows 二进制」。README 必须直说 | 架构师；采纳 |
| D24 | 容器替代真机 | **不接受**容器替代 WSL 真机验证 A5：容器内的 binfmt 注册形态、AppArmor profile、`/init`、nested userns 与 WSL 无对应关系，测了等于没测。支持矩阵如实写「仅 Ubuntu-24.04 已验证」，**禁止写「支持主流发行版」** | 架构师；采纳 |
| D25 | AppArmor userns 策略（原 P10，用户选 ①） | **本机实测不成立，方案保留待用。** 2026-12-05 真机（Ubuntu 24.04 / WSL2 kernel 6.18.33.1 / 普通用户 1000）实测：`apparmor_module=N`、`apparmor_restrict_unprivileged_userns=ABSENT`、`unprivileged_userns_clone=ABSENT`、`user/max_user_namespaces=30915`；bwrap 硬开关 rc=0，沙箱内 PID ns 与 user ns 均已更换 → **本机不需要任何 AppArmor 改动**。方案 ① 的实现（`packaging/apparmor/wslbridge-bwrap` + `scripts/setup/03-apparmor-userns.sh`）保留，供**非 WSL 的 Ubuntu 24.04** 命中该限制时使用；不得对外写成「该风险已消除」。验证判据仍是 `/proc/self/uid_map` 第一行不得为 `0 0 4294967295` | 用户选 ①；本机实测不命中（见修订记录） |
| D26 | 编号命名空间 | `D` = 已定决策、`P` = 待决策、`PRB-` = 真机探针，三套不许互借。QA 的探针原用 `P01…` 与待决策撞前缀，已改 `PRB-01` 起 | 我裁 |
| D27 | `argv` 总长上限 | **不写死 1 MiB**：启动读一次 `RLIMIT_STACK`，取 `min(1 MiB, RLIMIT_STACK/4)`，动态值写进 `hello.limits.max_argv_total`。测试必须从 `hello.limits` 取实际值再断言 | 架构师补严；采纳 |
| D28 | bwrap 解析顺序 | **三级、只在启动时解析一次、`realpath` 钉死、此后不查 PATH**：① 配置项（`--bwrap <path>` / `WSBRIDGE_BWRAP`）② `/usr/lib/wslbridge/bwrap`（D25 私有副本，优先于 PATH）③ PATH。理由：每次查 PATH 是经典劫持面。副作用（正面）：F1「缺 bwrap」可用配置项测，不需 root，可进 CI | 架构师 + 我裁 |
| D29 | uid 映射：**不传 `--uid/--gid`，用断言钉死** | **修订（我原方案被驳回并撤回）。** ① `uid_map` **文本不可作判据**：其 outside 列按「读它的进程所在 user namespace」渲染，宿主读与沙箱内读会打出不同数字；非特权进程在内核层面也不可能把自己映射到 outside-0（写 `uid_map` 需父 ns 的 `CAP_SETUID`），文本与内核规则冲突时说明没读对。② **禁止 `--uid`/`--gid`**：它只改「沙箱内用哪个 id」、不改映射；若映射为正常的 `0 1000 1`，inside 1000 不在映射内 → 进程变 `nobody(65534)`，症状是"权限错误"，会被误判成 policy bug。③ 改为 **A10 断言**（在宿主侧跑，用与 exec 相同的 argv 模板）：沙箱内写一个文件并 `id -u > in_id`，宿主侧断 `stat(file).st_uid == geteuid()` **且** `read(in_id) == geteuid()`；任一不过 → `SANDBOX_UNAVAILABLE` + `reason:"uid_mapping_mismatch"` + `sandbox_dead=true`。A10 进 F3 每 100 次抽样（约 5ms），因为它是唯一能发现「运行期映射被改掉」的检查。真机已验：属主 1000、`id -u` 1000 → A10 基线通过 | 我原裁 `--uid` 被架构师驳回并采纳；`05-check-uid-mapping.sh` 实测 SAFE_MAPPING |
| D30 | 补充组不映射（K13） | 非特权只能写单行 `gid_map`，调用者的其他组（`docker`/`sudo`/团队共享目录的组）在沙箱内不可见，`id -G` 只剩主组。**安全上是正向（权限收缩），功能上是负向**（访问组共享目录 `Permission denied` 但属主看起来对，极难归因）。要支持多 `--gid` 需装 `uidmap` + setuid bwrap，攻击面扩大，**MVP 不做**，写入已知限制与 README | 架构师；采纳 |
| D31 | `--uid/--gid` 的 argv 形态（待预判） | 若 S3a（`06-check-uid-flag.sh` 判定显式 `--uid/--gid` 可用）→ argv 必须写 `--uid $(geteuid) --gid $(getegid)`，**启动时取值、严禁硬编码字面量**（门禁 W06 拦数字字面量）。若 S3b（沙箱内变 65534 / bwrap 直接失败）→ **改走路线 B：不传 `--uid/--gid`，由 A10 双断言在每次 `hello` + 每 100 次抽样强制执行**；我认这个等价性——D29 的意图是「不依赖默认行为」，而 A10 保证一变就被抓住，手段从前置显式换成后置断言，目的达成。S3c（属主不符）不回参数修补，回设计层 | 架构师给形态；路线 B 的等价性由我裁 |
| D32 | M0 第一轮实测结论（进程开销维度） | 真机 1600 有效样本（Ubuntu-24.04 / WSL2 6.18.33.1，N=200/格，L1 空载荷 p50）：**A_wrap 152.5ms / B_direct 16.5ms / C_wsl 75.4ms**。→ ① 用户先前「包装层多花约 4 秒」**未复现**（Δwrap=136ms）；② **Δwsl 为负**：去掉包装后 WSL 路径比直连慢 4.6 倍；③ 账面 Δtotal=77ms 的收益**全部来自「去掉包装」，与 Linux 无关**。`analyze.py` 判 **NOT_WORTH_IT**（L1/L3 一致；L2 因 A 臂嵌套引号写坏、exit=1 被判不可判）。**结论范围：只测了进程创建开销，未测真实工具在 Linux 上的执行时间** | 真机实测 + analyze.py 判读；我裁 |
| D33 | 定位修订：「提速」暂列为负卖点 | ① **对外不得再用「本机提速」作主卖点**，README 必须写出「进程开销维度实测为负」；② 价值主张改为**隔离 + 环境一致性（PATH/nvm/cargo/pyenv 原样生效）+ 跨 Harness 复用同一后端**；③ 「提速」只有 **L4（真实工作负载）** 证明净收益后才可重新提出，L4 未过则永久摘除；④ **不宣布项目停止**——M0 缺 L4 这一维，此刻下「停」的结论同样是拍脑袋，只是方向相反 | 我裁（依 D10/D14） |

| D34 | L4 第一轮（探索性）结论 | 真机（夹具 2010 文件 + 50 MB，N=20，p50）：`tar` **C/B=0.42**（Linux 快 2.4 倍）、`git status` 1.67、`git rev-list` 1.80、`list` A 臂失效待重跑。**归因**：M0 的 WSL 每次调用固定开销约 59 ms，短命令全被它吃掉（git 实际工作仅 20 余毫秒，总耗 74 ms）；IO 重的 `tar` 把固定开销摊薄后 ext4 优势显现。→ **常驻连接是必要条件而非优化项**：每次调用重付 59 ms，等于判所有短命令死刑。**待办**：A 臂 `dir` 别名冲突与 grep 预检工作目录已修，需重跑一轮拿完整四/五条 | 我判；数字待重跑后定稿 |
| D35 | `/tmp` 不可作为跨调用状态 | 真机实测：WSL 在两次 `wsl.exe` 调用之间会终止发行版，systemd 下 `/tmp` 为 tmpfs → 夹具在第一次调用建好后（`linux_files=2010`）于第二次调用即消失（`cd /tmp/l4repo` → No such file）。→ 后端与适配器**不得把跨会话状态放 `/tmp`**；大文件 spill 只可作会话内临时物，会话结束即失效；持久记忆只能放 `$HOME/.cache` 或由调用方持有 | 真机实测；我裁 |

## 待决策（等用户拍板，每条带推荐项）

| 编号 | 问题 | 选项 | 推荐 | 不定的后果 |
|---|---|---|---|---|
| P02 | 是否提供一键安装脚本 | 提供 install.sh + install.ps1 / 只发二进制 | 提供（M2） | 影响试用转化，不影响技术可行性 |
| P03 | qoder 等国内 Harness 扩展点的探明责任 | 用户提供文档与内测资格 / 我方逆向探明 | 用户提供 | 适配层矩阵对应行只能标「待探明」，M2 无法排期 |
| P09 | 网络默认模式 | isolated + 失败时可 `net:shared` 重开 / 默认 shared | isolated | 可在 M1 内定，不占本轮决策预算 |

## 已关闭的待决项（留痕，不删除）

| 原编号 | 问题 | 去向 |
|---|---|---|
| P01 | 仓库名与发布时机 | → D15（wslbridge，public，Apache-2.0） |
| P04 | Windows 侧是否需独立 bridge | → D11（MVP 不做，M0 判定后再议） |
| P05 | M2 是否允许降级 | → D20（允许） |
| P06 | 止损阈值是否现在锁定 | → D14（不现在锁，M0 结束当天冻结） |
| P07 | interop 默认开启 | 撤回提问（D09/D13 已锁，重复提问浪费决策预算） |
| P08 | `$HOME` 默认绑定 | → D12（A 案） |
| P10 | AppArmor userns 三条备选 | → D25（用户选 ①） |

## 已撤回 / 被否决（留痕，不删除）

| 原提议 | 提议人 | 处置 | 原因 |
|---|---|---|---|
| `/mnt/<drive>` 只读 bind | 许清楚 | 撤回 | `execve` 只需读 + 执行位，ro-bind 拦不住执行 → 改 `/mnt` 完全不挂（D21） |
| 复用 `case collision` 错误码 | 严过关 | 不实现 | 后端不处理 win32 平面（D16） |
| 「沙箱内文件可信」作为承诺 | 许清楚 | 禁止表述 | `\\wsl$` 对全盘可达，路径权限拦不住反写（D13） |
| 跨边界写入默认拒执行 + `allow_untrusted` | 我（第一版裁定） | 撤回 | 产品核心用法是写代码再执行，默认拒第一天不可用；且并未真的多拦住什么（D13 修订） |
| `-NoLogo -NoProfile` 之外的 Windows 进程模型改造 | — | 未提议 | — |

## 修订记录

- 2026-12-05 初版：D01–D10 锁定。
- 2026-12-05 Phase 1 定案：新增 D11–D21；撤回 4 条；新增待决策 P02/P03/P09。
- 2026-12-05 风险轮：新增 D22–D24；新增 P10（AppArmor userns）。
- 2026-12-05 用户选定 P10 方案 ① → 锁为 D25；profile 与安装脚本落盘。
- **2026-12-05 D13 修订（我撤回自己的第一版裁定）**：不再要求「跨边界写入的可执行内容默认拒执行 + 必须显式 `allow_untrusted`」。原因：本产品核心用法就是「agent 写代码、然后执行它」，对「被 Windows 侧写过的文件」默认拒执行，第一天就不可用；对每个 `argv[0]` 做标记的成本与误报也不划算。替代：`04 §7.0` 写死「保证什么 / 不保证什么」两栏，并由门禁 **W05** 在 README 与各适配器文档里 grep 禁止性表述（`沙箱内文件可信`/`沙箱内代码安全`/`已隔离不可信代码`/`安全沙箱`），且必须存在「不判断被执行内容本身是否安全」。**这是承诺层收紧，不是安全能力放宽**——原方案没有真的多拦住什么，它只是把风险写进了没人读的地方。
- 2026-12-05 契约收口：新增 D26（编号命名空间）、D27（argv 动态上限）、D28（bwrap 三级解析）。同时修一处台账格式错误：D25 的编号列在两次编辑中被吃掉，已恢复并按编号升序重排全表。
