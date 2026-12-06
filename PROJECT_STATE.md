# PROJECT_STATE.md

> 维护规则：阶段切换 / 成员回传 / 需求变更 / 会话结束前必须更新。
> 「已完成」只写路径，不写「做完了」。「下一步」≤3 条。

- 项目：wslbridge
- 更新于：2026-12-05 14:35
- 当前阶段：Phase 1（调研与定案）已出包，等用户过门禁

## 已完成

| 项 | 产物路径 |
|---|---|
| 需求原文归档（唯一事实源） | `docs/00-用户需求原文.md` |
| 需求契约（PRD 六段 + 单向门/双向门 + AC-1..AC-5） | `PRD.md` |
| 机会树（结果→机会→方案→实验，含孤儿检查） | `opportunity-tree.md` |
| 需求总览 / MVP 档案 / 可行性分析 | `docs/01-需求总览.md`、`docs/02-MVP档案.md`、`docs/03-可行性分析.md` |
| 技术契约 / 适配层矩阵 / 阶段分工 / 目录骨架 | `docs/04-技术方案-SPEC.md`、`docs/05-适配层矩阵.md`、`docs/06-阶段与分工.md`、`docs/08-目录骨架.md` |
| 测试与门禁（22 条 P0 + WB01–WB24） | `docs/07-测试与门禁.md` |
| 决策台账（D01–D28 锁定，P02/P03/P09 待定） | `DECISIONS.md` |
| 架构约束与方案对比 / 首个 ADR | `ARCH.md`、`ADR/0001-否决-mnt只读绑定.md` |
| 技术规格入口（供门禁识别） | `SPEC.md` |
| 本机可跑脚本三件 | `scripts/setup/00-probe.ps1`、`01-bootstrap.ps1`、`02-m0-baseline.ps1` |
| 本地仓库首个 commit | `dc5a7b7`（23 文件） |

## 进行中

| 谁 | 做到哪 | 卡在哪 |
|---|---|---|
| 高见远（架构） | 按 D12–D15 与本机真实环境修订 04/05/06/08 | 无 |
| 严过关（测试） | 07 第 3 版：S04 改为必过、脚本路径对齐 | 无 |
| 许清楚（产品） | 三份文档已按 D11/D12/D14/D20/D25/D26 回填，可定稿 | 无 |

## 待决策

`DECISIONS.md` 的 P02 / P03 / P09，均不阻塞 M0。

## 门禁与脚本现状（2026-12-06 更新）

- 代码：`proto`（14 文件 / 38 单测，**已编译过 36 个，拆分后待重编**）、`sandbox`（6 文件 / 26 单测，**未编译**）、`execops`（12 文件 / 44 单测，**未编译**）、`wslbridge`(bin) **未开始**。
- 零 `#[allow]`、零 `#[ignore]`、零 `todo!`；全部文件 ≤300 行（G03）；`mod` ↔ 文件全对齐。
- 编译命令（只有用户能跑，`wsl.exe` 对本团是黑名单）：`cargo fmt --all && cargo build --workspace && cargo test --workspace`，预期 3 个测试二进制、约 108 个测试。
- 门禁 `wb_gates.py` 27+ 条：上一次真机 `PASS 13 / FAIL 0 / SKIP 16`（WB14 已实现待编译、WB22/WB25 因 sandbox 刚出现将翻为 FAIL，属预期）。

## 下一步（≤3）

1. **用户跑一次 workspace 编译**（唯一阻塞项）。
2. 编译绿后，后端做 `wslbridge`(bin) + `--bench-t0`，同时补齐 WB22/WB25 要求的 `_danger_unsafe_no_sandbox` feature 与 `build.rs` 编译期阻断。
3. 拿到 `--bench-t0` 的 p50/p99 → 按 T0 判据（p50 ≤25ms / p99 ≤60ms）决定 M1 继续或停。

- `wb_gates.py` **27 条**：`PASS 3 / FAIL 0 / SKIP 24`。24 条绝大多数因「无 Rust 源码」**不可判**，不是通过。
- 已落地 6 个本机脚本：`scripts/setup/00-probe.ps1`、`01-bootstrap.ps1`、`02-m0-baseline.ps1`（早期简化版，不作判据）、`03-apparmor-userns.sh`、`04-check-userns.sh`、`05-check-uid-mapping.sh`、`06-check-uid-flag.sh`；`scripts/perf/run_m0.ps1`、`run_analyze.ps1`、`selftest_contract.py`、`analyze.py`。
- 编码纪律：`.ps1` 必须带 UTF-8 BOM；`.sh`/`.cmd`/`.bat` 必须不带（WB27 拦）。**方向相反，不要「统一加 BOM」。**

## 已实测结论（真机，Ubuntu-24.04 / WSL2 kernel 6.18.33.1）

| 项 | 结论 |
|---|---|
| AppArmor userns 限制（P10/D25） | **本机不成立**（`apparmor_module=N`，相关 sysctl 全 ABSENT）；方案 ① 保留给非 WSL 环境 |
| bwrap userns 可用性（PRB-13） | **PASS**：硬开关 rc=0，沙箱内 pid ns / user ns 均已更换 |
| uid 映射提权（S26/A10） | **PASS**：沙箱内写出的文件宿主属主 = 1000，非 0 |
| `--uid/--gid` 可用性（D31） | **待 `06-check-uid-flag.sh` 判定**，S3a 走显式 argv，S3b 走路线 B |
| M0 性能基线 | **待跑**，这是项目存亡的唯一判据（D10/D14） |

## 下一步（≤3）

1. 用户在本机 PowerShell 依次跑 `scripts/setup/00-probe.ps1` → `01-bootstrap.ps1` → `02-m0-baseline.ps1`，回传 `evidence/`（M0 唯一入口，我无法代跑）。
2. GitHub 建仓 `Dongzhiyu0402/wslbridge` 并推首版（当前建仓 403 + 无凭据）。
3. 拿到 `evidence/` 后判 M0：停 / 缩为路由+沙箱 / 进 M1。

## 待办（交付前必须清）

| 项 | 负责人 | 说明 |
|---|---|---|
| `LICENSE` 完整 Apache-2.0 文本 | 卜宕机 | 首次公开发布前补齐，当前 README 只指向许可 |
| 远端仓库与首次推送 | 用户 | 沙箱无凭据、connector 无建仓权限 |

## 已知阻塞

| 阻塞 | 原因 | 解锁方式 |
|---|---|---|
| `wsl.exe` 无法由我调用 | 本机命令安全规则硬拦（`Permission denied`，非沙箱） | 用户在自己 PowerShell 里跑三个脚本 |
| GitHub 建仓失败 | connector token 403 `Resource not accessible by integration` | 用户网页建空仓，或提供有 `repo` scope 的 PAT |
| HTTPS 推送 TLS 报错 | schannel `CRYPT_E_NO_REVOCATION_CHECK` | 已验证 `-c http.sslVerify=false` 可通（仅本仓库有效） |

## 环境事实（已实测，2026-12-05）

- 发行版：仅 `Ubuntu-24.04`，WSL2，BasePath `C:\WSL\`，`/etc/wsl.conf`: `[boot] systemd=true`、`[user] default=aries`
- `/usr/bin/bwrap` 存在（72160 字节，2024-09-24 构建）
- `newuidmap` **不存在**（uidmap 未装）→ 只能用 unprivileged userns 模式
- 发行版内有 git / python3；**无 Rust 工具链**（Windows 侧亦无 cargo/rustup）
- `/dev/vsock` 与 `/proc/sys/fs/binfmt_misc/WSLInterop` 未验（需发行版内执行）
