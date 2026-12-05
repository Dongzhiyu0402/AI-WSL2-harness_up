# wslbridge

把 Windows 桌面 Harness 的命令执行与文件读写，交给一个**与 Harness 无关的 WSL2 常驻后端**；接入方只需写一份 50–150 行的翻译器。

它不是插件。插件只是把后端接进某一家 Harness 的适配器；真正干活的是「WSL2 常驻 agent + 根平面路径分流 + bubblewrap fail-closed 沙箱」这套后端。

## 先读这一段：两种情况这个项目对你没用

1. **你的项目放在 `C:\` 上。** 沙箱不挂 `/mnt`，所以看不见 drvfs 盘符路径。这类项目仍能用 Harness 原生执行，但拿不到本项目的隔离与提速。自查：对项目根调一次 `route.resolve`，`plane=="win32"` 就是这种情况。
2. **你的慢跟执行通道无关。** 如果 Harness 每次工具调用都多包一层 `pwsh -NoLogo -NoProfile`，那慢在包装层，去掉那一层就够了，不需要 Linux 后端。`scripts/setup/02-m0-baseline.ps1` 就是在测这件事。

---

## 为什么要做

各家 Harness 都在自己的插件层重写一遍「在 Linux 里执行命令、读写 Linux 文件、给命令上沙箱」——那是第 4 层重复做第 1、2 层已经有的东西。剥掉这层重复，剩下的是三件与 Harness 无关的事：

1. 命令在发行版登录 shell 里跑（PATH / nvm / cargo / pyenv 原样生效）；
2. 文件操作落在真实 Linux 文件系统上，不走 9P 共享通道；
3. 受限命令进 bubblewrap，缺 bwrap 直接失败，不裸奔。

## 当前状态（2026-12-05）

**只有设计与契约，没有可运行后端。** 这是有意的顺序：

> 本项目的核心假设是「Windows 上工具慢，主因是 Windows 侧的执行与文件通道」。这个假设**尚未在本机复现**。如果实测证明慢的主因其实与 Linux 无关，本项目应当缩为一行配置/插件并停止。

因此 M0 是量测阶段，不是编码阶段。在任何后端代码写出来之前，先判定：

- 工具调用耗时占端到端会话时长的比例（低于 30% 则工具快一倍用户只感知到 15%）
- `pwsh -NoLogo -NoProfile` 包装层的单次开销
- 常驻后端相对现状的净收益

**收益未经测量，本仓库不对外宣称提速。** 止损阈值会在 M0 结束时写进本文件，此后不再事后修改（DECISIONS D14）。

## 文档地图

| 文件 | 内容 |
|---|---|
| `docs/00-用户需求原文.md` | 需求唯一事实源，与任何文档冲突以此为准 |
| `docs/01-需求总览.md` | 问题陈述、承诺与不承诺的边界 |
| `docs/02-MVP档案.md` | 一页纸：三条硬验收、不做清单、成功指标、里程碑 |
| `docs/03-可行性分析.md` | 可证伪性、四臂实验设计、生态位对照、成本、转向条件 |
| `docs/04-技术方案-SPEC.md` | 进程拓扑、op 契约、会话模型、沙箱语义、路由算法、性能预算 |
| `docs/05-适配层矩阵.md` | 六类调用方各改哪、预计行数、语义缺口 |
| `docs/06-阶段与分工.md` | M0–M3 每阶段交付物、负责人、退出条件 |
| `docs/07-测试与门禁.md` | 22 条 P0 安全用例、性能基线实验、发行版矩阵、门禁编号 |
| `docs/08-目录骨架.md` | monorepo 模块划分与依赖方向 |
| `DECISIONS.md` | 决策台账（D01–D21 已锁，P 系列待拍板） |
| `PROJECT_STATE.md` | 当前进度、阻塞、下一步 |
| `ADR/` | 架构决策记录（含被否决方案的完整理由） |

## 环境要求

- Windows 10/11 + WSL2，一个 glibc 发行版（当前测试机为 Ubuntu-24.04，`systemd=true`）
- 发行版内 `bubblewrap`（Ubuntu 24.04 自带 `/usr/bin/bwrap`）；`uidmap` 建议安装
- 构建后端需要 Rust 工具链（装在发行版内，不在 Windows 侧）

## 怎么跑（M0 阶段）

```powershell
# 1. 探测环境，产出证据
powershell -ExecutionPolicy Bypass -File scripts/setup/00-probe.ps1

# 2. 准备发行版（装 rust 工具链、uidmap，验证 bwrap 与 userns）
powershell -ExecutionPolicy Bypass -File scripts/setup/01-bootstrap.ps1

# 3. M0 性能基线（三路径对照，产出 CSV + 结论）
powershell -ExecutionPolicy Bypass -File scripts/setup/02-m0-baseline.ps1
```

三个脚本只读或只装，不删任何东西。产出统一落到 `evidence/`。

## 安全边界（务必先读）

- **默认关闭 WSL interop**：沙箱内进程无法调用 Windows 程序。这是刻意行为，不是缺陷。
- 需要 interop 的人可以显式 opt-out，但响应会带 `degraded` 标记，此时**不得宣称沙箱完整**。
- **opt-out 会让风险等级变掉**：默认模式下沙箱内看不见 Windows 面；一旦 opt-out，Windows 用户态整个可见，逃逸面从「内核 0day」扩到「任意 Windows 二进制」。所以此时「MVP 不上 seccomp」这条从可接受变成不可接受——opt-out 只适合单人个人机上的短时调试。
- 后端有两类平面：Linux 平面由 bwrap 约束；Windows 平面（盘符路径、`\\wsl$`、`/mnt/c`）由路由层判定归属。`\\wsl$` 反向写入无法被路径权限拦住，因此**本仓库不承诺「沙箱内文件可信」**。
- **本工具不判断被执行内容本身是否安全**；沙箱的作用是限制它能碰到什么，不是审查它做了什么。经 Windows 侧写入发行版的脚本，在沙箱内会被照常执行——这一点不隐瞒，也不打算靠拦截解决。
- 已知残留风险（详见 `docs/04` §4.7）：默认允许 `$HOME` 读写（否则第一天不可用），未列入 deny 的凭据仍可读；MVP 不上 seccomp，挡不住定向 syscall 逃逸。多租户共享后端前必须改配置。

## 许可

Apache-2.0。完整许可证文本在首次公开发布前补齐（见 `PROJECT_STATE.md` 待办）。
