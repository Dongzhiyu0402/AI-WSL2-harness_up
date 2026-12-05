# wslbridge

把 Windows 桌面 Harness 的命令执行与文件读写，交给一个**与 Harness 无关的 WSL2 常驻后端**；接入方只需写一份 50–150 行的翻译器。

它不是插件。插件只是把后端接进某一家 Harness 的适配器；真正干活的是「WSL2 常驻 agent + 根平面路径分流 + bubblewrap fail-closed 沙箱」这套后端。

## 先读这一段：两种情况这个项目对你没用

1. **你的项目放在 `C:\` 上。** 沙箱不挂 `/mnt`，所以看不见 drvfs 盘符路径。这类项目仍能用 Harness 原生执行，但拿不到本项目的隔离与环境一致性。自查：对项目根调一次 `route.resolve`，`plane=="win32"` 就是这种情况。
2. **你的慢跟执行通道无关。** 如果 Harness 每次工具调用都多包一层 `pwsh -NoLogo -NoProfile`，那慢在包装层，去掉那一层就够了，不需要 Linux 后端。`scripts/setup/02-m0-baseline.ps1` 就是在测这件事。

---

## 为什么要做

各家 Harness 都在自己的插件层重写一遍「在 Linux 里执行命令、读写 Linux 文件、给命令上沙箱」——那是第 4 层重复做第 1、2 层已经有的东西。剥掉这层重复，剩下的是三件与 Harness 无关的事：

1. 命令在发行版登录 shell 里跑（PATH / nvm / cargo / pyenv 原样生效）；
2. 文件操作落在真实 Linux 文件系统上，不走 9P 共享通道；
3. 受限命令进 bubblewrap，缺 bwrap 直接失败，不裸奔。

## 当前状态（2026-12-05）

**只有设计与契约，没有可运行后端。且第一轮实测结果对「提速」这个卖点是坏的。**

真机 M0 基线（Ubuntu-24.04 / WSL2 kernel 6.18.33.1，每格 200 样本，空载荷 p50）：

| 路径 | p50 | 相对直连 |
|---|---|---|
| A 现状（Harness 包装器 → 工具） | **152.5 ms** | 慢 9.2 倍 |
| B 直连 CreateProcess | **16.5 ms** | 基准 |
| C 走 WSL2（`wsl.exe -d -- bash -lc`） | **75.4 ms** | 慢 4.6 倍 |

三句话把结论说完：

1. 网上常说的「包装层多花 4 秒」在本机**没有复现**，包装开销只有 136 ms。
2. **去掉包装（一行改动）比迁到 Linux 更划算**：直连 16.5 ms，走 WSL 要 75.4 ms。
3. 所以「本机提速」在**进程开销**这一维上是**负的**，账面那 77 ms 收益全部来自「去掉包装」，与 Linux 无关。

**但这不等于项目该停。** 本实验只测了「进程创建开销」，**没有测「真实工具（npm/cargo/git/pytest）在原生 Linux 上跑得快多少」**——如果收益在那一维，结论会翻。补测计划见 `docs/06`，未过则「提速」永久摘除。

当前价值主张因此收窄为：**隔离 + 环境一致性（PATH/nvm/cargo/pyenv 原样生效）+ 跨 Harness 复用同一后端**。

止损阈值按 D14 在 M0 收尾时写入本文件。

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
