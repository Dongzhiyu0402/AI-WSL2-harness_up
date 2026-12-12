# PROJECT_STATE.md

> 维护规则：阶段切换 / 成员回传 / 需求变更 / 会话结束前必须更新。
> 「已完成」只写路径，不写「做完了」。「下一步」≤3 条。
>
> 本文件在 2026-12-09 与 2026-12-12 各重写过一次：旧版本停留在 Phase 1、有两段互相矛盾的
> 「下一步」。**过期的状态比没有状态更糟**，旧内容以 git 历史为准。

- 项目：wslbridge
- 更新于：2026-12-12 16:40
- 当前阶段：**M1-T1 收口**（T0 已验证；只读 + 原子写齐全；`/etc` 例外尝试后撤回）

## 已完成（可运行，非文档）

| 项 | 路径 | 测试 |
|---|---|--:|
| 协议地基：信封、19 错误码、`Method`、JSON 深度 64 | `crates/proto` | 52 |
| 沙箱 argv：逐目录 bind、禁 `--unshare-all`/`-try`/`--uid` | `crates/sandbox` | 23 |
| 执行：bwrap 三级解析、spawn/超时/进程组、A10、状态目录、`b64` 编解码 | `crates/execops` | 91 |
| 后端：fd 劫持、NDJSON、`hello`/`exec`/`route.resolve`/`fs.read`/`fs.list`/`fs.write`/`--bench-t0` | `crates/wslbridge` | 38 |
| **合计** | — | **204（真机全绿）** |

**T0 结论（已验证）**：`p50_ms 2.507`（N=200）/ `p99 3.101` / `over_80ms 0` / `a10_pass true`。
四项独立验证：沙箱真建起来、A10 属主 1000→1000 未提权、计时随工作量、`exit 7` 是结果。
证据：`evidence/T0/bench-t0.md`。

## 关键失败留档（都写进了代码注释与 README）

| 事故 | 症状 | 根因 | 处置 |
|---|---|---|---|
| `/etc` 覆盖 | **bwrap 完全起不来**（`Can't create file at /etc/resolv.conf`），所有 exec exit 1 | ① 宿主 `resolv.conf` 是符号链接指向 `/mnt/wsl/resolv.conf`，`/mnt` 不挂 → 悬空；② `/etc` 是只读 bind，不能在其中建文件 | 撤回注入（`execops::etc::ACTIVE=false`），K14 回到"未修"；正确修法是 `/etc` 改 tmpfs + 逐文件 bind |
| `.sh` 变 CRLF | `$'\r': command not found`，脚本全崩 | 无 `.gitattributes`，`core.autocrlf` 把 `.sh` 也转了 | 加 `.gitattributes`（`*.sh eol=lf` / `*.ps1 eol=crlf`），工作区归一为 LF |
| 日志报告未发生的事 | 覆盖已停用，日志仍打 `etc_override <- …` | `prepare()` 与日志没跟 `argv` 的开关联动 | 加 `etc::ACTIVE` 单一真相：未启用则不复制、不记日志 |

## 已知限制

| 编号 | 限制 | 影响 | 计划 |
|---|---|---|---|
| K14 | 沙箱内 `/etc/resolv.conf` 悬空（符号链接指向不挂的 `/mnt`） | DNS 不可用 | 需 `/etc` as tmpfs 重构，**排在 net 决策之后** |
| K17 | 沙箱 `net` 恒为 `isolated`（`--unshare-net`），无网络接口 | 任何联网命令失败；`npm i` / `cargo fetch` 不可用 | 需 04 §4.2 `net=shared`，涉威胁模型，待用户拍板 |
| K15 | 环境变量名 `WSBRIDGE_BWRAP` 少一个 L | 只能靠注释解释 | 不改（D44：三处已冻结） |
| K18 | `fs.write` 只支持 atomic，`stream` 明确 `UNSUPPORTED` | >8 MiB 写入不可用 | M1-T2 |

## 下一步（≤3，每条都等用户拍板）

1. **net 决策**：是否放开 `net=shared`。放开才能谈"装依赖"；不放开则沙箱永远不能联网（推荐先定这个）。
2. **`/etc` as tmpfs 重构**：只有 net 放开后才值得做，否则是给锁着的门配钥匙。
3. **交付说明**：把 T0 数字、能力清单、四条已知限制写成一份可直接给人看的东西。
