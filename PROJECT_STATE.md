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
