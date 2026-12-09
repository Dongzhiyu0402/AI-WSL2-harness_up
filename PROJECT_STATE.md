# PROJECT_STATE.md

> 维护规则：阶段切换 / 成员回传 / 需求变更 / 会话结束前必须更新。
> 「已完成」只写路径，不写「做完了」。「下一步」≤3 条。
>
> 本文件在 2026-12-09 重写过一次：此前版本停留在 Phase 1，且有两段互相矛盾的「下一步」与
> 「M0 待跑」。**过期的状态比没有状态更糟**，所以直接整篇替换，旧内容以 git 历史为准。

- 项目：wslbridge
- 更新于：2026-12-09 09:25
- 当前阶段：**M1-T1**（T0 闸门已通过并验证）

## 已完成（可运行，非文档）

| 项 | 路径 | 测试 |
|---|---|--:|
| 协议地基：信封、19 个错误码、`Method` 枚举、JSON 深度 64 | `crates/proto` | 38 |
| 沙箱 argv 构造：逐目录 bind、禁 `--unshare-all`/`-try`/`--uid` | `crates/sandbox` | 23 |
| 执行：bwrap 三级解析、spawn/超时/进程组回收、A10、状态目录 | `crates/execops` | 46 |
| 后端二进制：fd 劫持、NDJSON 循环、`hello`、`exec`、`--bench-t0` | `crates/wslbridge` | 12 |
| **合计** | — | **119**（真机 0 失败） |

**T0 结论（已验证）**：`p50_ms 2.507`（N=200）/ `p99 3.101` / `over_80ms 0` / `a10_pass true`。
四项独立验证全过：沙箱真建起来（pid ns 不同、`/mnt` 不可见）、**A10 属主往返 1000→1000 未提权**、
计时随工作量（`sleep 0.05`→57ms、`0.2`→205ms）、`exit 7` 是结果不是 error。
证据：`evidence/T0/bench-t0.md`；判据：README 冻结表（D14→D37）；决策 D45/D46/D47。

## 进行中

| 谁 | 做什么 | 状态 |
|---|---|---|
| 严过关（测试） | T0 裁决 + 归档证据 | 已派，待回 |
| 贝洛奇（后端） | M1-T1a/T1b：`path.rs`（`O_NOFOLLOW`/`openat2`）、`allow.rs`、`open.rs`、`route.resolve`、`fs.read`、`fs.list` | **已落盘，待用户跑测试确认 183 绿** |

**T1a/T1b 的实测缺口（已修，留痕）**
- 扩展长度前缀 `\\?\UNC\` 被我误当"剥头"处理，实际要"还头"→ 已改 `normalize_extended_prefix`（`Cow` 版）
- 前缀大小写敏感是后端的真缺口：`\\?\unc\` 会报出误导性的 `relative_without_cwd` → 已改 `eq_ignore_ascii_case`
- 补两条交叉用例：短输入不 panic、裸 `\\?\` 回落 cwd

## 已知限制（不修就不能对外说"能用"）

| 编号 | 限制 | 影响 | 计划 |
|---|---|---|---|
| K14 | 沙箱内 `/etc/resolv.conf` 悬空 | **DNS 不可用**：`npm i` / `cargo fetch` / `apt` 必失败 | M1-T1c 补 `/etc` 三例外 |
| K15 | 环境变量名 `WSBRIDGE_BWRAP` 少一个 L | 只能靠注释解释 | 不改（D44：三处已冻结） |
| K16 | `resolved_by` 有一处不可复现的历史观测 | 12-08 报 `/usr/bin/bwrap`、12-09 报 `/usr/lib/...`，同一二进制 | 旧值作废；已要求后端补回归测试 |

## 下一步（≤3）

1. 后端交付 T1a/T1b（`route.resolve` + `fs.read` + `fs.list`），用户编译一次。
2. 测试出 T0 裁决并把验证写入 `evidence/T0/`。
3. T1c：`fs.write`（temp+rename + etag）与 `/etc` 三例外（解 K14）—— 这两件是"能装依赖"的前提。

## 门禁与环境事实

- `wb_gates.py` 29 条：最近一次真机 `PASS 13 / FAIL 8 / SKIP 8`。8 条红里 **5 条是扫描器误判**
  （注释/测试文件/拒绝清单/对象不存在），已打回测试改判据；**WB04 是真问题**（`starts_with` 字符串比）；
  WB22/WB25 待后端补逃生开关与 `build.rs`。
- 编码纪律：`.ps1` 必须带 UTF-8 BOM；`.sh`/`.cmd`/`.bat` 必须不带（WB27）。**方向相反，不要统一加 BOM。**
- 发行版：Ubuntu-24.04 / WSL2 kernel 6.18.33.1 / systemd=true / 默认用户 aries(1000)。
  `newuidmap` 不存在，只能走 unprivileged userns。`/usr/lib/wslbridge/bwrap` 是独立副本（inode 35134）。
- **`wsl.exe` 对本团全体成员与本人均被命令黑名单拦住**：所有需要执行发行版内二进制的验证，
  只能由用户跑；本团的职责是写脚本与判读结果。

## 阻塞与待办（不影响当前开发）

| 项 | 说明 |
|---|---|
| GitHub 首次推送 | connector 403、沙箱无凭据；用户网页建仓或提供 PAT |
| `LICENSE` 完整文本 | 首次公开发布前补齐，当前 README 只指向许可 |
