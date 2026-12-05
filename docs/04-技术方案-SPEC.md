# 04 技术方案 SPEC — wslbridge

> 本文是 Phase 2 开工的契约。凡是这里没写死的，后端会自己猜，猜出来的就是返工。
> 所有性能数字分两类：**已锁定**（有实测或物理下界）与 **待 M0 实测校准**（只给目标值，标明是假设）。
> 引用决策编号见 `DECISIONS.md`（D01–D28 已定；P02、P03、P09 待决）。

- 版本：v0.1（Phase 1 定稿）
- 作者：高见远（首席架构师）
- 适用：MVP = exec + fs(read/write/list) + 根平面路由 + bwrap fail-closed（D03）

---

## 0. 术语与代价（出现即写全）

```
[术语] 常驻后端 / backend
[人话] 一个住在 Linux 发行版里的常驻小程序，Windows 上的编辑器把命令交给它执行。
[决定] Rust 静态二进制，单进程，一发行版一实例；Windows 侧不常驻（MVP）。
[代价] 高：后端一旦常驻，就要管会话、管回收、管泄漏；换实现语言等于重写。

[术语] 根平面路由 / root-plane routing
[人话] 一个路径属于 Windows 还是属于 Linux，由一套统一规则判定，不是每个 Harness 各猜一次。
[决定] 由 `route.resolve` 这个 op 统一实现；后端只服务 Linux 平面，Windows 平面交回调用方。
[代价] 中：规则错了会让文件写到意想不到的地方，但规则是纯函数，可 fuzz、可回归。

[术语] fail-closed
[人话] 沙箱没准备好就拒绝干活，而不是"先跑起来再说"。
[决定] 三条判定（缺 bwrap / bwrap 起不来 / 逃逸断言不过）任一成立 → 全部 exec 返回错误。
[代价] 低：用户可能看到"不能用"，但不会看到"以为隔离了其实没隔离"。

[术语] interop
[人话] WSL 允许 Linux 里直接执行 Windows 的 .exe，这条通道是沙箱的漏口。
[决定] 三重关闭：不挂 /mnt、不挂 /init、清 WSL_INTEROP 且 /run 为 tmpfs。
[代价] 高：发行版内不能调 Windows 程序（用户已知并接受，D09）。
```

---

## 1. 进程与部署拓扑

```
 ┌───────────────────────────── Windows 宿主 ─────────────────────────────┐
 │                                                                        │
 │  ┌──────────────────┐   (1) 扩展点调用                                   │
 │  │ Harness 进程      │──────────────┐                                    │
 │  │ WorkBuddy/qoder/  │              │  形态六选一：                       │
 │  │ Codex/ClaudeCode/ │              │  hook / MCP tool / VSIX API /      │
 │  │ Cursor            │              │  per-prompt 子进程 / IDE 宿主      │
 │  └──────────────────┘              ▼                                    │
 │                          ┌────────────────────┐                          │
 │                          │ 适配器 adapter       │  (2) 翻译层            │
 │                          │ 50–150 行，无状态    │  harness 语义 → op      │
 │                          │ 唯一职责：双向翻译    │                        │
 │                          └─────────┬──────────┘                          │
 │                                    │ (3) NDJSON over stdio               │
 │                                    │     spawn: wsl.exe -d <distro>      │
 │                                    │            --cd / --exec <backend>  │
 └────────────────────────────────────┼────────────────────────────────────┘
                                      │  ◄── WSL2 VM 边界（virtio / hvsocket）
 ┌────────────────────────────────────┼────────────────────────────────────┐
 │ 发行版 (Ubuntu-24.04，本机实测)      ▼                                    │
 │                          ┌────────────────────────────┐                  │
 │                          │ 后端 backend (常驻)         │ (4) 唯一执行者    │
 │                          │ · session 状态机            │                  │
 │                          │ · policy（mounts+allowlist）│                  │
 │                          │ · routing（纯函数）          │                  │
 │                          │ · fsops（openat2，沙箱外）   │                  │
 │                          │ · sandbox（生成 bwrap argv） │                  │
 │                          └───┬────────────────────┬────┘                  │
 │                              │ (5a) spawn         │ (5b) 直接 syscall     │
 │                              ▼                    ▼                      │
 │                   ┌────────────────────┐   ┌──────────────────┐          │
 │                   │ bwrap 子进程        │   │ 文件系统          │          │
 │                   │ (每次 exec 一个)    │   │ openat2 逐段校验  │          │
 │                   │ unshare: user/pid/  │   └──────────────────┘          │
 │                   │ net/ipc/uts/cgroup  │                                 │
 │                   │ ro-bind /usr /lib … │                                 │
 │                   │ rw-bind 项目根       │                                 │
 │                   │ /mnt 不挂 /init 不挂 │                                 │
 │                   └────────────────────┘                                 │
 │                                                                          │
 │  可选（不进 MVP 主链路）：Unix socket 服务端                              │
 │    $XDG_RUNTIME_DIR/wslbridge/backend.sock                               │
 │    消费者只能是「发行版内的进程」——见 §1.3 的事实约束                      │
 └──────────────────────────────────────────────────────────────────────────┘
```

### 1.1 各段启动者 / 生命周期 / 降级

| 段 | 谁启动 | 生命周期 | 失败时降级 |
|---|---|---|---|
| Harness 进程 | 用户 | 用户决定 | 与本项目无关 |
| 适配器 | Harness（hook/子进程/扩展宿主） | 跟随 Harness 或其单次调用 | 适配器自身异常 → 回退到 Harness 原生执行（不静默假装成功） |
| `wsl.exe` 转发 | 适配器 spawn | 与 stdio 连接同寿 | 发行版未启动 → 由 `wsl.exe` 拉起；`wsl.exe` 失败 → `SPAWN_FAILED` |
| 后端进程 | 适配器经 `wsl.exe --exec` 拉起 | **与 stdio 连接同寿**（连接断 = 进程退） | 见 §1.2 |
| bwrap 子进程 | 后端 | 与单次 exec 同寿（`--die-with-parent`） | 见 §3.3 fail-closed |

### 1.2 后端进程生命周期：连接即会话域

**决定**：后端不做 daemon 化，**由 stdio 连接驱动**。连接关闭 → 后端收到 EOF → 关闭全部 session → 退出。

理由（三条，缺一不可）：
1. 免装 systemd unit / 免处理升级时旧进程残留，MVP 少一个运维面。
2. 天然多租户隔离：不同 Harness 各自一条连接，互不可见。
3. 泄漏面收敛：进程死了，bwrap 子进程因 `--die-with-parent` 一并死。

**代价（必须写进用户可见文档）**：每次 Harness 启动都要付一次 `wsl.exe` 冷启动。这是本项目最大的性能不确定项，**M0 的首要测量对象**（D10）。D11 已定：**Windows 侧不做常驻 bridge**，由 M0 的 `Δ_net` 实测自动判定；届时若判定需要，**再回到用户面前重新拍板**（不是自动开启）。后端在设计上保留"多连接"语义，以便将来加 bridge 时不用改协议层——但 MVP 不实现 bridge。

### 1.3 传输层的物理事实（不是取舍，是约束）

`AF_UNIX` socket **不能跨越 WSL2 VM 边界**。Windows 的 AF_UNIX 实现只在 Windows 内部有效；`\\wsl.localhost\...` 只承载文件操作，不承载 socket 语义。因此：

| 通道 | 谁在用 | 是否跨边界 | MVP |
|---|---|---|---|
| stdio NDJSON | Windows 侧任意 Harness | 是（经 `wsl.exe` 管道） | 主通道 |
| Unix socket | **发行版内**进程（发行版内的 harness、CI、远程开发） | 否 | 可选，同一份 op 定义 |

D04「Unix socket 可选」按此落地：socket 是**发行版内的第二入口**，不是 Windows 侧的替代传输。Windows 侧想省掉 `wsl.exe` 开销，只有 bridge 进程一条路——而 D11 已定 MVP 不做 bridge。**这一条要在评审时明确告知用户，避免"以为有 socket 就不用付 wsl.exe 开销"的误解。**

### 1.4 帧格式

- **NDJSON**：一行一个 JSON-RPC 2.0 对象，`\n` 结尾，行内不得含裸换行（字符串内换行按 JSON 转义）。
- **stdout 独占**：后端启动第一步做 `dup(1)` 存为 `proto_fd`，然后把 fd 1 重定向到 fd 2。此后所有协议帧写 `proto_fd`，所有日志写 fd 2。**目的：任何第三方库 `println!` 都不会污染协议流。**
- 单帧硬上限 **16 MiB**；超限 → `PAYLOAD_TOO_LARGE` + `reason:"frame"`，并**丢弃该帧继续服务**（不崩溃）。
- **JSON 嵌套深度上限 64**（本文件签发，见 §1.4.1）；超限 → `PAYLOAD_TOO_LARGE` + `reason:"depth"`。
- 未知字段：**忽略**（前向兼容）。未知 `method`：`-32601`（硬要求见 §2.1）。

### 1.4.1 JSON 嵌套深度上限 = 64

**取值依据（为什么是 64 而不是更小或更大）**：

| 考量 | 说明 |
|---|---|
| 真实需求 ≤ 10 | 本协议最深的合法路径是 `hello.router.rules[].subcmd_in[]`（约 4 层）与 `exec` 的 `env` / `sandbox.degraded_reasons`（约 4 层）。留 6 倍余量 |
| **上限只能往上改** | 调高是向后兼容的；调低会打断已经合法的调用方。**所以初始值必须偏宽松**，这是唯一一次可以"大方"的时机 |
| 必须低于 `serde_json` 的 128 兜底 | serde_json 默认 `RECURSION_LIMIT = 128`。我们的 64 先触发，报的是**我们的确定性错误码**；若定在 128 以上，报出来的会是库的通用错误，调用方无法分支 |
| 是 2 的幂 | 好记、好测、好在文档里对齐 |

**深度定义（必须写死，否则实现与测试会各算各的）**：

- 最外层的 `{` 或 `[` 计为深度 **1**；
- 每进入一层 `{` 或 `[` 加 1，每退出减 1；
- **标量（string / number / bool / null）不增加深度**；顶层是标量的帧深度为 0；
- 深度达到 **64 必须成功**；**65 必须拒绝**。两个点都要有测试（与 §2.2 的"等于上限必须成功"是同一条纪律）。

**实现要求（这条比数字本身重要）**：

**不要手写一个 JSON 预扫描器去数括号。** 那等于新写一个必须正确处理字符串转义（`\"`、`\\`、代理对）的词法分析器——一旦有 bug，攻击者用构造过的字符串就能**静默绕过深度检查**。用自制解析器实现的安全控制，比没有更糟，因为它看起来有。

要求分两段：

| 段 | 做什么 | 为什么 |
|---|---|---|
| 1 | 用 `serde_json` 解析（**保留它的 128 兜底，不调 `disable_recursion_limit()`**） | 栈安全由久经考验的库保证，不自己兜 |
| 2 | 在已解析的 `Value` 树上**用显式栈迭代**算深度，超过 64 → 拒绝 | 迭代不递归，不会爆栈；也不需要第二个解析器 |

代价是多一次 `Value` 分配（有 16 MiB 帧上限兜着，可接受）。v0.2 若要省这次分配，再考虑流式深度计数——**MVP 不做**。

**禁止**：调 `disable_recursion_limit()` 后自行计数。那是拿掉库的保护再自己补一个更弱的。

---

## 2. op 协议契约

### 2.1 信封与方法集

```json
{"jsonrpc":"2.0","id":"<string|number>","method":"<m>","params":{...}}
```

| 类别 | 方法 | 说明 |
|---|---|---|
| 生命周期 | `hello` | 握手 + 版本协商，**必须第一条** |
| 生命周期 | `session.open` / `session.close` / `session.ping` | D07 后端自管会话 |
| **业务 op（MVP 共 5 个）** | `exec` | 执行命令 |
| | `fs.read` | 读文件 |
| | `fs.write` | 写文件 |
| | `fs.list` | 列目录 |
| | `route.resolve` | 路径平面判定 |

**`method` 必须是显式枚举，未知 `method` 的处理是硬要求**：

| 要求 | 说明 |
|---|---|
| 未知 `method` → `METHOD_NOT_FOUND`（-32601） | 且 `data.err` 给 `"METHOD_NOT_FOUND"`、`data.reason` 给出**收到的原字符串**（便于定位是谁在调不存在的 op） |
| **不许假成功** | 三种写法一律禁止：① 返回 `{"result":{}}`；② 把未知 method 当成 `exec` 执行；③ 靠 `match` 的默认分支吞掉。**"没实现"与"实现了但没效果"必须可区分**——否则适配器会把"后端还没做"误判成"调用成功但结果为空"，然后拿着空结果继续往下跑 |
| `method` 大小写敏感 | `Exec` ≠ `exec`。别用大小写不敏感去"容错"，那会让 typo 静默变成另一种语义 |
| 未实现的方法也算未知 | M1-T0 阶段 `session.*` / `fs.*` 尚未实现（见 §2.1 末的「M1-T0 阶段的实现范围」），调用它们**必须**返回 `METHOD_NOT_FOUND`，不许返回 `{"result":{}}` |

**为什么这条要写进规格而不只留在测试文档**：它是"实现者最容易图省事"的地方。`match method { ... _ => Ok(json!({})) }` 这种写法能通过编译、能跑、不报错，只在集成时暴露。规格里点名禁止，比测试里断言更早生效。
| 通知 | `<id>.chunk` | 流式分片（服务端 → 客户端，无 `id`，带 `params.req`） |
| 通知 | `<id>.progress` | 长任务进度（预留，MVP 不发） |

`hello` 握手（**失败即断连**，不许降级）：

```json
→ {"jsonrpc":"2.0","id":0,"method":"hello","params":{
     "proto":"wslbridge/1",
     "client":{"name":"workbuddy","version":"1.0.0"},
     "distro":"Ubuntu-24.04",
     "capabilities":["chunked","openat2"]
   }}
← {"jsonrpc":"2.0","id":0,"result":{
     "proto":"wslbridge/1",
     "backend":{"version":"0.1.0","build":"<git-sha>"},
     "distro":{"name":"Ubuntu-24.04","kernel":"待 M0 实测采集","userns":true},
     "sandbox":{"level":"full","bwrap_version":"待 M0 实测采集"},
     "limits":{"max_frame_bytes":16777216,"max_inflight_ops":8,
               "max_sessions":64,"default_timeout_ms":120000,
               "max_argv_strlen":131072,"max_argv_count":4096,
               "max_argv_total":1048576,        // = min(1 MiB, RLIMIT_STACK/4)，见 §2.2
               "max_env_count":256}
   }}
```

`limits` 必须把所有上限**如实报给调用方**，不许只活在代码里——适配器要据此在本地就拦住超限参数，而不是每次都发给后端吃一个 `PAYLOAD_TOO_LARGE`。`max_argv_total` 是启动时按 `RLIMIT_STACK` 算出来的动态值（§2.2）。

`proto` 不匹配主版本 → `PROTOCOL_VERSION_MISMATCH`，后端**主动关闭连接**。理由：协议不同版本的 op 语义可能相反，硬跑比不跑更危险。

**`session.open` 参数**（D13 的 `interop` 与 §4.2 的 `net` 只能在这里定，不许 per-op 切换）：

```json
{"ttl_ms": 300000,        // int，默认 300000；0 = ephemeral（请求结束即关）
 "net": "isolated",       // "isolated"（默认）| "shared"，见 §4.2
 "interop": "off",        // "off"（默认）| "allow"，见 §4.6.3；allow 会置 level=partial-interop
 "label": "workbuddy"}    // string|null，仅用于审计日志，不参与任何判定
```

返回：

```json
{"session":"s-7f3a",
 "sandbox":{"level":"full","degraded":false,"degraded_reasons":[],
            "bwrap":true,"net":"isolated","interop":"off"},
 "policy":{"epoch":"a3f9c1","denied_paths":["/home/aries/.ssh","/home/aries/.aws"]},
 "expires_at_ms": 1733...}
```

`policy.denied_paths` 是 B1（§4.3）要求的"暴露面可见"，只给路径不给内容。

#### M1-T0 阶段的实现范围（防止适配器作者按规格去调不存在的 op）

`session.open` / `session.close` / `session.ping` 是 **M2 的交付物**，M1-T0 不实现（后端按 T0 范围只做 `hello` + `exec` + `route.resolve` + `protocol`）。这一阶段的约定：

| 项 | M1-T0 行为 |
|---|---|
| `session.open` 等生命周期方法 | **未实现**，调用返回 `METHOD_NOT_FOUND`（-32601）。**不许返回"假成功"**——那样适配器会以为会话已建立 |
| `net` | 固定 `isolated`，**不可配置**，并在 `hello.sandbox.net` 里**如实回报 `"isolated"`**（不是省略字段） |
| `interop` | 固定 `off`，同样在 `hello.sandbox.interop` 里如实回报 |
| `sandbox.level` | 沙箱还是 stub 时必须报 `"none"`，**不许报 `"full"`**（§4.7 的如实声明纪律） |
| `hello.capabilities` | 必须如实列出**已实现**的方法集；适配器据此判断能用什么，**不许**用"规格里有"来推断 |

**为什么必须写进规格而不只留在代码注释**：适配器作者读的是 `docs/04`，不是后端源码。规格里不写，他们就会按 §2.1 去调 `session.open`，拿到 `METHOD_NOT_FOUND` 后分不清是"还没实现"还是"我调错了"。

**`hello.capabilities` 是唯一的权威**：M1-T0 应报 `["exec","route.resolve"]`（加已实现的机制名如 `chunked`、`openat2`），未实现的一律不列。**不要在规格里维护一份"已实现清单"** —— 那会和代码漂移，而 `capabilities` 由代码生成不会漂移。

### 2.2 `exec`

```json
{
  "session": "s-7f3a",          // string|null，null → 临时会话
  "cwd": "/home/u/proj",        // 必填，根平面路径（接受 UNC/盘符形式，后端内部先 route.resolve）
  "argv": ["npm","test"],       // 必填，string[]，长度 ≥1
  "shell": false,               // bool，默认 false。true 时 argv 交给登录 shell -lc 解析
  "env": {"NODE_ENV":"test"},   // object<string,string>，默认 {}
  "env_mode": "clean",          // "clean"|"inherit"，默认 "clean"
  "stdin": null,                // string|null，内联，≤ 65536 字节
  "stdin_b64": null,            // string|null，二进制输入，与 stdin 互斥
  "timeout_ms": 120000,         // int，默认 120000，范围 [1000, 3600000]
  "max_output_bytes": 1048576,  // int，默认 1 MiB，范围 [4096, 16777216]，按 stdout/stderr 各计
  "tty": false,                 // bool，默认 false。MVP 仅支持 false
  "op_id": null                 // string|null，调用方自带的幂等/追踪标识，仅回传
}
```

**成功结果**（注意：**超时也是成功结果**，不是 error —— 见下方「正交事实」）：

```json
{
  "exit_code": 0,                 // int|null。timed_out 时为 124
  "signal": null,                 // string|null，被信号杀死时非 null，如 "SIGKILL"
  "timed_out": false,             // bool。与 exit_code 正交，必须独立上报
  "stdout": "…",                  // 内联时存在
  "stderr": "…",
  "stdout_encoding": "utf8",      // "utf8"|"base64"
  "stderr_encoding": "utf8",
  "stdout_len": 3,                // int，截断/spill 后仍必须给真实总字节数
  "stderr_len": 0,
  "stdout_truncated": false,
  "stderr_truncated": false,
  "spill": null,                  // 超 max_output_bytes 时见下
  "duration_ms": 812,
  "session": "s-7f3a",            // 实际使用的会话 id（临时会话也返回）
  "sandbox": {"level":"full","degraded":false,"degraded_reasons":[],
              "bwrap":true,"net":"isolated"},
  "op_id": null
}
```

**正交事实规则（与 `07-测试与门禁.md` §1.3 一致，测试会直接打这个形状）**：

`exit_code` / `signal` / `timed_out` 是三个**互相独立**的事实，禁止用分支把其中一个藏起来。反例：`timed_out ? {ok:false} : {ok:true, exit_code}` —— 这会让调用方无法区分"命令自己 exit 124"与"被我们杀掉"，也会让"既超时又产出了部分输出"这种真实情况无法表达。

**超时的语义归属**：
- `exec` 超时 → **成功结果**，`timed_out:true` + `exit_code:124` + `signal:"SIGKILL"`，`stdout`/`stderr` 保留已收集的部分。
- 错误码 `TIMEOUT`（-32001）**只用于"产不出结果"的情形**：后端自身在收集阶段卡死、或帧写出阶段超时。正常命令超时不许返回 `TIMEOUT`。
- `stdout_len` / `stderr_len` 必须是**真实总字节数**，即使内容被截断或走 spill。测试用例会用它判断"是否漏收了输出"。

**溢出策略（`max_output_bytes` 之后）**：

```json
"spill": {
  "stdout": {"path":"/run/wslbridge/s-7f3a/spill/01H...stdout",
             "bytes": 41234567, "sha256":"…"},
  "stderr": null,
  "ttl_ms": 600000
}
```

`spill.path` 是**发行版内**路径。调用方用 `fs.read` 按 `offset/length` 分片取，取完发 `fs.write` 不行——**清理靠会话关闭 + TTL 清扫**（默认 600 s），不新增 `unlink` op。这是刻意的：op 面越小，跨 Harness 的翻译成本越低。

**为什么默认 `shell:false`**：`shell:true` 会引入引号转义、glob 展开、管道语义三重不确定性，且 `-lc` 会 source 用户 profile（沙箱内可写的 profile 是持久化通道）。默认数组直传，`shell:true` 显式开启，日志记录 `shell=true` 以便审计。

#### `exec` 的输入上限（写死，必须预检，不许让内核返回 E2BIG）

| 项 | 上限 | 超限返回 | 理由 |
|---|---|---|---|
| 单个 `argv` 元素字节数 | **131072**（`MAX_ARG_STRLEN` = 32 × 4096） | `PAYLOAD_TOO_LARGE` + `reason:"argv_len"` | 内核硬限制，超过必然 `E2BIG` |
| `argv` 元素个数 | **4096** | `PAYLOAD_TOO_LARGE` + `reason:"argv_count"` | 实用上限；超过说明调用方在拼一个巨型命令，该改用脚本文件 |
| `argv` 总字节（含 `env` 的 key+value） | **1048576**（1 MiB），但取 `min(1 MiB, RLIMIT_STACK/4)` | `PAYLOAD_TOO_LARGE` + `reason:"argv_total"` | 内核的实际上限是 `RLIMIT_STACK/4`（默认 8 MiB 栈 → 2 MiB）。我们取 1 MiB 与 `RLIMIT_STACK/4` 的**较小值**，见下方说明 |
| `env` 条目数 | **256** | `PAYLOAD_TOO_LARGE` + `reason:"env_count"` | — |
| `env` 的 key 格式 | `[A-Za-z_][A-Za-z0-9_]*` | `INVALID_PARAMS` + `detail.field:"env"` | 非法 key 会被 shell 静默丢弃，静默丢弃比报错难查得多 |

**边界语义**：恰好等于上限**必须成功**，不许"等于就拒"。测试要覆盖 `= 上限` 与 `= 上限 + 1` 两个点（QA 的 S15 按此断言）。

**为什么必须预检**：不预检的话，内核返回 `E2BIG`，我们只能映射成 `SPAWN_FAILED`——那会让调用方以为是环境问题去查发行版，实际是自己参数写大了。**把调用方的错归因成环境问题，是最贵的错误。**

**为什么 `argv_total` 不能只写死 1 MiB**：内核对 argv+env 字符串总量的实际限制是 `RLIMIT_STACK / 4`（默认栈 8 MiB → 2 MiB）。若用户或某个 Harness 把 `RLIMIT_STACK` 调到 2 MiB，实际限制降到 512 KiB——此时我们若只按 1 MiB 放行，就会放过去再被内核以 `E2BIG` 打回，又落回"归因成环境问题"那个坑。

所以**启动时读一次 `RLIMIT_STACK`，算出 `effective_argv_total = min(1048576, rlimit_stack/4)`，写进 `hello.limits`**，让调用方一开始就知道真实上限。这一条也进 `hello` 返回体，不许只活在代码里。

（`MAX_ARG_STRLEN = 131072` 是内核硬常量 `32 × PAGE_SIZE`，不随 `RLIMIT_STACK` 变，所以单个元素的上限可以写死。）

**禁止调用方注入的两个环境变量**（安全，不是风格）：

`exec.env` 里出现 `WSL_INTEROP` 或 `WSLENV` → **拒绝**，返回 `INVALID_PARAMS` + `reason:"env_forbidden"`。

不许静默忽略。理由：静默忽略会让调用方以为"我设了它就该生效"，从而在 `interop:"off"` 下误判自己的命令为什么跑不了 Windows 程序。这两个变量只能由后端按 `interop` 模式决定（`off` = 不设；`allow` = 从父进程继承原值，见 §4.6.3），**永远不接受调用方赋值**。这是 interop 三重机制（§4.6）里 M3 那一层的完整性保证——否则"清 WSL_INTEROP"这条可以被一次 `exec.env` 绕过。

### 2.3 `fs.read`

```json
{
  "session": "s-7f3a",   // 必填
  "path": "/home/u/proj/a.rs",  // 必填
  "offset": 0,           // int ≥0，默认 0
  "length": 8388608,     // int，默认 8 MiB，上限 8 MiB
  "encoding": "auto",    // "auto"|"utf8"|"base64"，默认 "auto"
  "if_none_match": null  // string|null，ETag
}
```

```json
{
  "data": "…", "encoding": "utf8",
  "bytes": 1234, "size": 1234, "eof": true,
  "etag": "1234:1723021200000000000:393",
  "mode": 420, "mtime_ns": 1723021200000000000,
  "unchanged": false
}
```

- `encoding:"auto"`：先试 UTF-8，非法字节 → 自动 base64 并置 `encoding:"base64"`。**绝不静默替换非法字节为 U+FFFD**（那会悄悄损坏二进制）。
- `etag = "<size>:<mtime_ns>:<inode>"`。命中 `if_none_match` → 返回 `{"unchanged":true,"etag":"…"}`，不返回 `data`。
- **不是** UTF-8 的文件名/路径：走 `path_b64` 变体字段（M2 实现，MVP 遇到非 UTF-8 路径返回 `BAD_PATH`）。

### 2.4 `fs.write`

两种模式，由 `write_mode` 选：

```json
// 模式 A：atomic（默认，≤ 8 MiB）
{"session":"s-7f3a","path":"/home/u/proj/a.rs","write_mode":"atomic",
 "data":"…","encoding":"utf8","create_parents":false,"mode":420,"expect_etag":null}

// 模式 B：stream（> 8 MiB）
{"session":"s-7f3a","path":"/home/u/proj/big.bin","write_mode":"stream","phase":"begin"}
→ {"stream_id":"w-91c2"}
{"session":"s-7f3a","stream_id":"w-91c2","write_mode":"stream","phase":"chunk",
 "data":"…","encoding":"base64"}          // 每片 ≤ 512 KiB 原始字节
{"session":"s-7f3a","stream_id":"w-91c2","write_mode":"stream","phase":"end"}
→ {"bytes":41234567,"path":"/home/u/proj/big.bin","etag":"…"}
```

- **两种模式都必须走 `<target>.wslbridge-tmp-<uuid>` + `rename()`**，保证崩溃时目标文件不半写。
- `expect_etag` 非 null 时做乐观并发控制：实际 etag 不匹配 → `IO_ERROR`（`data.reason:"etag_mismatch"`）。MVP 必须实现，否则两个 Harness 同时改一个文件会静默丢写。
- `create_parents:false` 时父目录不存在 → `IO_ERROR`（`reason:"no_parent"`），不自动建目录（自动建目录 = 意外的目录结构污染）。
- stream 中途断连 → 临时文件由会话清扫删除，目标文件不动。

### 2.5 `fs.list`

```json
{
  "session":"s-7f3a","path":"/home/u/proj",
  "recursive":false,"max_depth":1,
  "max_entries":1000,          // 默认 1000，硬上限 10000
  "include_hidden":false,
  "include_stat":true,
  "order":"name",              // "name"|"mtime"|"size"
  "filter":{"glob":"*.rs"},    // 可选，简单 glob（仅 * 与 ?）
  "cursor":null
}
```

```json
{
  "entries":[{"name":"a.rs","type":"file","size":1234,"mtime_ns":…,
              "mode":420,"link_target":null}],
  "next_cursor":"eyJvIjoiYS5ycyJ9",   // null 表示取完
  "truncated":false,
  "scanned":37
}
```

- **必须有上限**：`max_entries` 默认 1000，硬上限 10000，超限 `truncated:true` + `next_cursor`。禁止无上限列表。
- `type:"symlink"` 时 `link_target` 给原始目标；`fs.list` **不跟随**符号链接（跟随会绕过 allowlist 检查）。

### 2.6 `route.resolve`

```json
{"path":"\\\\wsl.localhost\\Ubuntu-24.04\\home\\u\\proj\\a.rs",
 "cwd":null, "must_exist":false}
```

```json
{
  "plane":"distro",                       // "distro"|"win32"|"denied"
  "distro":"Ubuntu-24.04",                // plane=distro 时
  "distro_path":"/home/u/proj/a.rs",      // plane=distro 时
  "win32_path":"\\\\wsl.localhost\\Ubuntu-24.04\\home\\u\\proj\\a.rs", // plane=win32 时
  "normalized":true,
  "inside_allowlist":true,
  "exists":null,                          // must_exist=false 时不探测
  "reason":null                           // plane=denied 时给原因码
}
```

`route.resolve` 是**纯函数 + 可选 stat**，不改文件、不建目录、不解析到磁盘（除 `must_exist:true`）。所有适配器必须用它，不许自己实现一套判定（否则六家 Harness 六套规则，文件写到意想不到的地方）。

### 2.7 统一错误码表

错误对象：

```json
{"jsonrpc":"2.0","id":"7","error":{
  "code":-32004,"message":"path not allowed",
  "data":{"err":"PATH_NOT_ALLOWED","detail":"…","retryable":false,
          "plane":"distro","hint":"…"}}}
```

| 名称 | code | 触发条件 | 调用方应做 | 可重试 |
|---|---|---|---|---|
| `PARSE_ERROR` | -32700 | 帧不是合法 JSON | 修适配器序列化；**断连重连** | 否 |
| `INVALID_REQUEST` | -32600 | 缺 `jsonrpc`/`method` | 修适配器 | 否 |
| `METHOD_NOT_FOUND` | -32601 | 未知 `method` | 降级到 `hello.capabilities` 里的能力集 | 否 |
| `INVALID_PARAMS` | -32602 | 参数 schema 不符；或 `exec.env` 含 `WSL_INTEROP`/`WSLENV`（`reason:"env_forbidden"`） | 修适配器；`data.detail.field` 指名哪个字段 | 否 |
| `INTERNAL` | -32603 | 后端未预期错误 | 上报 + 带 `data.trace_id`；**不要盲目重试** | 视情况 |
| `SPAWN_FAILED` | -32000 | `wsl.exe` 起不来 / 后端二进制不可执行 / fork 失败；或连接被意外关闭（`reason:"session_lost"`，由适配器合成，见下方第 5 条） | 检查发行版是否已安装、二进制权限；`session_lost` 时重建会话后重发一次；**重试 1 次后放弃** | 1 次 |
| `TIMEOUT` | -32001 | **后端自身**产不出结果（收集阶段卡死 / 帧写出超时 / fs op 超 30 s）。**命令自己超时不算**，那走 `exec` 结果的 `timed_out:true` | 见 §2.2「超时的语义归属」；fs op 可重试 | 是（fs 只读） |
| `SANDBOX_UNAVAILABLE` | -32002 | §3.3 三条判定任一成立 | **停止一切 exec**，向用户报"沙箱不可用"；不得自行降级裸跑 | 否（需人修环境） |
| `BWRAP_MISSING` | -32003 | `bwrap` 找不到 / 不可执行 / `--version` 非 0 / 版本过低。`data.reason` 区分：`not_found` / `not_executable` / `version_check_failed` / `version_too_old` | 提示 `apt install bubblewrap`；**不得降级裸跑** | 否 |
| `PATH_NOT_ALLOWED` | -32004 | 路径不在 allowlist / 判定为 win32 平面 / `..` 穿出 / symlink 逃逸 | 调 `route.resolve` 看 `data.plane`；win32 平面**改用宿主原生文件 API** | 否 |
| `SESSION_NOT_FOUND` | -32005 | `session` 不存在 / 已回收 / 属于别的连接 | `session.open` 重建，重发一次 | 1 次 |
| `INTEROP_BLOCKED` | -32006 | 试图执行 Windows 二进制，或访问 `/mnt/*` | 改用发行版内原生工具；**这是设计意图不是故障** | 否 |
| `PAYLOAD_TOO_LARGE` | -32007 | 单帧 > 16 MiB（`reason:"frame"`）；JSON 嵌套深度 > 64（`reason:"depth"`，§1.4.1）；或内联字段超阈值、`argv`/`env` 超 §2.2 上限（`reason:"field"` / `"argv_len"` / `"argv_count"` / `"argv_total"` / `"env_count"`） | 字节数超限→改走分片；深度超限→改适配器 schema（几乎总是调用方 bug）；参数超限→缩小参数 | 否 |
| `UNSUPPORTED` | -32008 | `tty:true`、`recursive+max_depth>1`（MVP 未实现项） | 读 `hello.capabilities`，走替代路径 | 否 |
| `IO_ERROR` | -32009 | 权限不足 / 磁盘满 / `etag_mismatch` / 目标非普通文件 | 看 `data.reason`；`etag_mismatch` 应重读后重写 | 视 reason |
| `PROTOCOL_VERSION_MISMATCH` | -32010 | `hello.proto` 主版本不符 | 升级适配器或后端；**不得继续** | 否 |
| `BUSY` | -32011 | in-flight op 超 `max_inflight_ops` | 指数退避（100ms 起，上限 2s，加抖动）后重发 | 是 |
| `CANCELLED` | -32012 | 客户端发 `$/cancelRequest` | 忽略结果 | 否 |
| `BAD_PATH` | -32013 | 含 NUL、非法 UTF-16 代理对、非 UTF-8 且未用 `_b64` 变体、空 path | 修适配器 | 否 |

**四条硬纪律**：
1. `SANDBOX_UNAVAILABLE` / `BWRAP_MISSING` / `INTEROP_BLOCKED` 三类，适配器**不得**自动回退到"不经后端直接执行"——那等于把 D08 作废。
2. 所有错误必须带 `data.err` 字符串（稳定）+ `data.retryable`（布尔）。适配器按字符串分支，不按数字分支（数字会重排）。
3. `data.detail` 不得包含文件内容、env 值、token（安全基线 §六）。
4. 服务端不得用 `error` 表达"业务失败"：`exit_code != 0` 是**成功结果**，不是 error。

**第 5 条（由适配器合成，后端不产生）**：连接被意外关闭（EOF 且无响应）时，**适配器必须自己合成**一个错误对象给上层，不许把 EOF 变成静默挂起：

```json
{"err":"SPAWN_FAILED","reason":"session_lost","retryable":true,
 "message":"后端连接已断开，重开即可（会话状态不恢复）"}
```

理由：后端被 `kill -9` 时不可能自己发错误帧。若不规定适配器合成，用户看到的是"命令卡住"而不是"连接断了，重开即可"。这与 `03-可行性分析.md` 的 R4（"杀 agent 后 5 秒内必须报错"）是同一条要求的两端。

### 2.7.1 与 `07-测试与门禁.md` §1.2 错误码的对账（我是契约唯一签发人，此处裁定）

QA 提出了一套更细的 `WB-ERR`（16 个），其中 4 个与本节冲突或本节未覆盖。裁定如下：**以本节表中的 `data.err` 为唯一公共码名**（当前 19 个），QA 的细分全部落到 `data.reason` 枚举。这样既有稳定码名，又不丢 QA 需要的诊断粒度。

其中**用户点名要求的七个不可改名**：`SANDBOX_UNAVAILABLE` / `BWRAP_MISSING` / `PATH_NOT_ALLOWED` / `SESSION_NOT_FOUND` / `TIMEOUT` / `INTEROP_BLOCKED` / `SPAWN_FAILED`。这七个是硬约束，其余 12 个由本文件签发、同样只增不改不删。

> **计数纪律**：码名数量**以 §2.7 的表为准，正文不维护计数**。这次出现"18 个"的错误说法，就是因为数字写在正文里而表在变。凡是要引用数量，直接写"见 §2.7 表"，不要抄一个数字——抄来的数字会在表变化后静默变成错的，而错的状态比缺一个数更糟。

**`data.reason` 已扩到 35 个，仍由本文件签发**（`errors.rs` 的 `Reason` 枚举）。新增的那些不是实现者擅自加的，全部对应这几轮拍板的决策：

| reason 组 | 来源决策 |
|---|---|
| `argv_len` / `argv_count` / `argv_total` / `env_count` | D27 的 `exec` 输入上限（§2.2） |
| `env_forbidden` | S17：`exec.env` 注入 `WSL_INTEROP`/`WSLENV` 必须拒绝 |
| `userns_unavailable` / `apparmor_userns_restricted` / `uid_map_identity` / `uid_not_mapped` / `uid_mapping_mismatch` | §4.7 F2 拆出的三个 userns reason + D29 的 A10 两类失败 |
| `interop_residual` | §4.6.1：探测发现 interop 在沙箱内仍可见（启动期） |
| `plane_win32` / `other_distro` / `unc_unsupported` / `relative_without_cwd` / `ambiguous` | §5.1 判定表与 §2.7.2 的越界细分 |
| `policy_deny` | §4.3 B2：deny 命中必须明确报错，不许静默 ENOENT |
| `session_lost` | §2.7 第 5 条：由适配器合成 |

**签发规则不变**：`data.err`（19 个）是稳定公共契约，**只增不改不删**；`data.reason` 是诊断细分，可以随决策增加，但**每次新增必须在 §2.7 的表或本节登记来源**，否则下一个人看到 35 个 reason 会以为是实现者自己发明的。

| QA 的 `WB-ERR` | 本节的 `data.err` | 本节 `data.reason` | 说明 |
|---|---|---|---|
| `SANDBOX_UNAVAILABLE` | `SANDBOX_UNAVAILABLE` | `bwrap_selfcheck_failed` | 同名 |
| `SANDBOX_START_FAILED` | `SANDBOX_UNAVAILABLE` | `bwrap_start_failed` | F2 判定 |
| `SANDBOX_ESCAPE_DETECTED` | `SANDBOX_UNAVAILABLE` | `escape_assertion_failed` | F3 判定；`detail.failed_assert` 给 A1–A10 的编号 |
| `SANDBOX_USERNS_UNAVAILABLE`（本文件新增） | `SANDBOX_UNAVAILABLE` | `userns_unavailable` / `apparmor_userns_restricted` / `uid_map_identity` / `uid_not_mapped`（`--uid` 落进未映射区，沙箱内变 65534）/ `uid_mapping_mismatch`（A10 属主不符） | F2 判定：bwrap 存在但真的建不出 user ns。三个 reason 分别对应「未知原因」/「AppArmor 拦的」/「命令成功但 uid_map 是恒等映射（等于没隔离）」，**修法各不相同，必须分开报** |
| `INTEROP_ENABLED` | `SANDBOX_UNAVAILABLE` | `interop_residual` | 检出 interop 残留（4 形态）→ 按 F3 处理，全停 |
| `PATH_OUT_OF_ROOT` | `PATH_NOT_ALLOWED` | `outside_allowlist` | R1/R2/R6/R7 |
| `PATH_SYMLINK_ESCAPE` | `PATH_NOT_ALLOWED` | `symlink_escape` | R3；`openat2` 返回 `EXDEV` |
| `PATH_INVALID` | `BAD_PATH` | `nul_byte` / `invalid_utf16` / `too_long` / `empty` | 本节把 `PATH_INVALID` 独立为 `BAD_PATH`，因为它与"路径合法但越界"是两种完全不同的修法 |
| `CASE_COLLISION` | **不实现** | — | 理由见下 |
| `ROUTE_UNRESOLVED` | `PATH_NOT_ALLOWED` | `other_distro` / `unc_unsupported` / `relative_without_cwd` | 判定表 #3/#7/#10 |
| `ROUTE_AMBIGUOUS` | `PATH_NOT_ALLOWED` | `ambiguous` | 同一路径匹配到 ≥2 个 roots 且深度相同（policy 配置错误，加载期本应拦住） |
| `SESSION_BUSY` | `BUSY` | `inflight_limit` | 本节用 `BUSY`，与 JSON-RPC 生态惯例一致 |
| `TIMEOUT` | 见 §2.2 | — | **语义已改**：命令超时走结果字段，不走错误 |
| `INPUT_TOO_LARGE` | `PAYLOAD_TOO_LARGE` | `frame` / `field` | |
| `ARG_INVALID` | `INVALID_PARAMS` | — | 用 JSON-RPC 标准码，`detail.field` 指名 |
| `OP_UNKNOWN` | `METHOD_NOT_FOUND` | — | 同上 |
| `FRAME_TOO_LARGE` | `PAYLOAD_TOO_LARGE` | `frame` | |
| `FS_READ_FAILED` / `FS_WRITE_FAILED` / `FS_LIST_FAILED` | `IO_ERROR` | errno 名（`EACCES` / `ENOSPC` / `etag_mismatch` / `no_parent` / `not_regular`） | 合并为一个码 + reason，避免码表爆炸；errno 名比三段式码名更好搜 |
| `INTERNAL` | `INTERNAL` | — | 同名，同样"出现即视为测试失败" |

**为什么 `CASE_COLLISION` 不实现**：本节的分工是**后端只服务 distro 平面**（§5.1 #6，win32 平面直接交回调用方）。distro 平面是大小写敏感的，物理上不存在"两个大小写不同的名字指同一文件"。大小写碰撞只发生在 win32 平面，而那部分判定责任在适配器/宿主（§5.5）。**把这个判定放进后端 = 让后端去理解 Windows 语义 = 违反平面分流的设计前提。** 若 QA 要在 win32 平面测碰撞，那是适配器用例，不进后端契约。

**错误对象的最终形状**（JSON-RPC 2.0 强制 `code` 为整数，故 QA 想要的扁平 `{code:"STRING"}` 放不进 `error` 顶层，改为在 `data` 里给完整视图）：

```json
{"jsonrpc":"2.0","id":"7","error":{
  "code":-32004,
  "message":"path not allowed",
  "data":{
    "err":"PATH_NOT_ALLOWED",       // 稳定码名，按它分支
    "reason":"symlink_escape",      // 细分原因，QA 用例按它断言
    "message":"resolved target escapes allowlist root",
    "detail":{"failed_assert":null,"errno":"EXDEV","field":null},
    "retryable":false,
    "op":"fs.read"
  }}}
```

`req_id` 不重复放进 `data` —— 它就是 JSON-RPC 的 `id`，重复一份会让两处不一致成为可能。

### 2.7.2 三条字段命名与形状的裁定（QA 会按这三条写断言）

**裁定 1：全协议一律 `snake_case`，包括 exec 的三事实。**

QA 的文档写的是 `{exitCode, signal, timedOut}`，我的 §2.2 写的是 `{exit_code, signal, timed_out}`。**以 `snake_case` 为准**，理由：本协议其余所有字段（`max_output_bytes`、`write_mode`、`distro_path`、`if_none_match`…）都是 snake_case，混用 camelCase 会让适配器在两家 Harness 之间转换时多一次映射，且 TS 侧 `camelCase` 转换会把 `exit_code` 变成 `exitCode` 从而掩盖这个不一致——直到某天有人直接读原始 JSON 才炸。

QA 的 S14/S21 断言请改为 `exit_code` / `timed_out` / `signal`。

**裁定 2：`PATH_NOT_ALLOWED` 与 `BAD_PATH` 必须分开，我同意，且已经分开。**

QA 说得对：越界与格式非法是两种修法。映射如下（不是合并）：

| 情况 | `data.err` | `data.reason` | 修法 |
|---|---|---|---|
| 归一化后越出 allowlist 根 | `PATH_NOT_ALLOWED` | `outside_allowlist` | 改路径 / 改 policy |
| 符号链接解析后越界 | `PATH_NOT_ALLOWED` | `symlink_escape` | 去掉链接或改 policy |
| 判定为 win32 平面 | `PATH_NOT_ALLOWED` | `plane_win32` | 改用宿主原生 API |
| 含 NUL 字节 | `BAD_PATH` | `nul_byte` | 修调用方 |
| 非法 UTF-16 代理对 | `BAD_PATH` | `invalid_utf16` | 修调用方 |
| 超 `PATH_MAX`（4096） | `BAD_PATH` | `too_long` | 修调用方 |
| 空 path 且无 cwd | `BAD_PATH` | `empty` | 修调用方 |

注意最后四行的共同点：**调用方永远不该产生这种输入**，所以它们和"越界"分属不同层级的错误。合并成一个码会让适配器无法决定"该报错给用户看还是该修自己"。

**裁定 3：「只暴露一种错误形状」我同意，但 `error.code` 这个整数不能去掉。**

QA 引的 runtime-defensive「同一结果的多种表示必须在公共接口归一化」是对的，我按它落地了：**规范形状就是 `error.data`，它是唯一让调用方分支的地方**。

但 JSON-RPC 2.0 §5.1 规定 `error.code` **必须是整数**。如果为了"一种形状"把它改成字符串 `"SANDBOX_UNAVAILABLE"`，所有通用 JSON-RPC 客户端（含 LSP 风格的库）会解析失败或行为未定义。这是拿"内部一致性"换"与传输标准不兼容"，不划算。

因此规则写死：

| 字段 | 类型 | 谁读它 |
|---|---|---|
| `error.code` | int | **只有**不支持 `data` 的通用 JSON-RPC 客户端做粗分类。适配器与测试**不许**读它 |
| `error.data.err` | string（稳定） | 所有分支判断读这个 |
| `error.data.reason` | string（稳定枚举） | 细分断言读这个 |
| `error.data.{message,detail,retryable,op}` | — | 展示 / 诊断 / 重试决策 |

`error.code` 与 `data.err` 是 **1:1 可推导**的（§2.7 的表就是那个映射），所以不构成"同一结果的多种表示"——那说的是**语义重复且可能不一致**的字段。这里整数码是传输层要求，字符串码是语义层标识，分工明确，且不一致会在启动自检里被抓到（后端启动时断言两张表长度相同、双向可映射）。

**给 QA 的一句话**：断言写 `data.err` + `data.reason`，不要写 `error.code`。若某条用例需要 `error.code` 才能断言，说明我在 §2.7 的映射表漏了一行，直接打我。


### 2.8 大文件阈值表（"零拷贝"的诚实版本）

跨 WSL2 边界不存在真正的零拷贝——至少要过一次用户态序列化 + 一次管道传输。所以本项目的目标不是零拷贝，而是**常数内存 + 不二次落盘**：

| 场景 | 阈值 | 策略 | 峰值内存 |
|---|---|---|---|
| `exec` stdout/stderr | ≤ 64 KiB | JSON 内联 | < 256 KiB |
| `exec` stdout/stderr | 64 KiB – `max_output_bytes` | JSON 内联（默认上限 1 MiB） | ≤ 2.7 MiB |
| `exec` stdout/stderr | > `max_output_bytes` | 截断 + 落盘 spill + 返回 `spill_ref` | 由上限决定 |
| `fs.read` | ≤ 64 KiB | 内联 | < 256 KiB |
| `fs.read` | 64 KiB – 8 MiB | 单帧 base64（`length` 显式指定） | ≤ 11 MiB |
| `fs.read` | > 8 MiB | **调用方按 `offset/length` 循环拉，每次 ≤ 8 MiB** | ≤ 11 MiB |
| `fs.write` | ≤ 8 MiB | `atomic`：单帧 + 临时文件 + rename | ≤ 11 MiB |
| `fs.write` | > 8 MiB | `stream`：begin / chunk(512 KiB) / end | ≤ 1.5 MiB |
| `exec` stdin | > 64 KiB | 调用方先 `fs.write` 到 spill 目录，再用 `argv` 里的 `$(cat …)` 或重定向——**MVP 不支持大 stdin 内联** | — |

阈值理由：64 KiB 让单帧远小于任何管道缓冲区的高水位，避免写端阻塞放大尾延迟；8 MiB 是 base64 后 10.7 MiB，仍在 16 MiB 帧上限内，留 5 MiB 余量给信封。

---

## 3. 会话模型

### 3.1 状态机

```
                    session.open
                          │
                          ▼
                    ┌───────────┐
        ┌──────────►│   idle    │◄──────────┐
        │           │ refcount=0│           │
        │           └─────┬─────┘           │
        │                 │ attach          │ op 全部结束
        │                 ▼                 │ (inflight=0)
        │           ┌───────────┐           │
        │           │ attached  │           │
        │           │ refcount≥1│           │
        │           └─────┬─────┘           │
        │                 │ op 开始          │
        │                 ▼                 │
        │           ┌───────────┐           │
        │           │   exec    │───────────┘
        │           │ inflight≥1│
        │           └─────┬─────┘
        │                 │
        │   session.close / 连接断 / TTL / hard-lifetime
        │                 ▼
        │           ┌───────────┐
        └───────────│  closed   │  (终态，不可复活)
                    └───────────┘
```

四个状态即 `idle / attached / exec / closed`，与 D07 一致。

**不变式（每条都要有测试）**：

| # | 不变式 | 违反后果 |
|---|---|---|
| I1 | `closed` 不可再被任何 op 引用（引用 → `SESSION_NOT_FOUND`） | 复活僵尸会话 |
| I2 | `exec` 态**永不**被空闲回收器关闭；只有 op 自身超时能打断 | 长任务被无故杀死 |
| I3 | 连接断 → 该连接拥有的全部会话立即 `closed`，不等 TTL | 会话泄漏 |
| I4 | `refcount` 归零是进入 `idle` 的唯一条件；`inflight>0` 时 refcount 归零仍算 `exec` | 状态错乱 |
| I5 | `session.close` 时若有 inflight op → 先 SIGKILL 全部子进程，再置 `closed`，返回 `closed:true, killed:N` | 进程泄漏 |

### 3.2 四类调用方 → 同一抽象

| 调用方 | 真实形态 | 映射到 session 的方式 | 适配器要做的事 | 坑 |
|---|---|---|---|---|
| **无会话 MCP** | 每次 tool call 独立，client 可能每次新建连接 | 适配器持一个**按 `(cwd, caller_id)` 键的会话池**，连接级复用 | 池化 + 空闲 60 s 释放 | 不池化 = 每次付握手；池化 = 要处理 `SESSION_NOT_FOUND` 重建 |
| **每 prompt 一进程**（Claude Code） | 进程起 → 干活 → 进程死 | 进程生命周期 ≡ 连接生命周期 ≡ 会话生命周期；进程退出时后端靠 **stdio EOF 自动清场** | 无需显式 close（但建议发 `session.close` 争取优雅） | 不能假设 adapter 一定优雅退出，**必须靠 EOF 兜底** |
| **长连接状态机**（Codex Thread/Turn/Item） | Thread 长活，Turn 是批次，Item 是单步 | Thread → session；Turn → 一组 op 的 `op_id` 前缀；Item → 单 op | 维护 Thread→session 映射；Turn 结束发 `session.ping` 保活 | 一个 Thread 里 cwd 会变 → **cwd 是 per-op 参数，不是 session 属性** |
| **IDE 宿主**（Cursor） | 宿主进程活几小时，偶发调用 | 长期 `attached`，靠 `session.ping` 保活 | 定时 ping（间隔 < TTL/3） | 宿主休眠（笔记本合盖）会让 ping 断 → TTL 要够长或 ping 失败即重建 |

**关键设计决定**：`cwd` 是 **op 参数**，不是 session 属性。理由：四类调用方里有三类会在一个会话内换目录；把 cwd 绑到 session 会逼出"一个目录一个 session"的爆炸式增长（正是 dsh 一目录一 preset 的老问题）。

### 3.3 空闲超时与回收

| 参数 | 默认 | 范围 | 说明 |
|---|---|---|---|
| `ttl_ms`（idle 态） | 300000（5 min） | [10000, 3600000] | 仅 `idle` 且 refcount=0 时计时 |
| `hard_lifetime_ms` | 86400000（24 h） | [60000, ∞) | 到点强制关闭（防长期资源滞留） |
| `ephemeral`（`ttl_ms:0`） | 关 | — | 请求结束即关，用于一次性 MCP 调用 |
| 回收器 tick | 30000 | 固定 | 一次扫描全部会话 |
| `max_sessions`（全局） | 64 | [1, 256] | 超限 → `session.open` 返回 `BUSY` |
| `max_sessions_per_conn` | 16 | [1, 64] | 超限 → `BUSY` |
| spill TTL | 600000（10 min） | 固定 | 会话关闭时立即清，TTL 是兜底 |

回收器**只做一件事**：遍历，对满足 `state==idle && refcount==0 && now-ts>ttl` 或 `now-created>hard_lifetime` 的会话执行关闭。**不做"启发式清理"**——启发式在会话管理里等于随机杀进程。

---

## 4. 沙箱语义规格（重点，写死）

### 4.1 bwrap 约束项总表

| 项 | 值 | 理由 |
|---|---|---|
| `--die-with-parent` | 必开 | 后端死 → 子进程死，杜绝孤儿 |
| `--new-session` | 必开 | 阻断 `TIOCSTI` 注入到父终端 |
| `--unshare-user` | 必开 | 无特权 user ns；同时是 bwrap 工作的前提 |
| `--uid <CALLER_UID>` / `--gid <CALLER_GID>` | **必开（D29）**，数值来自启动时 `geteuid()`/`getegid()`，严禁硬编码 | 不依赖 bwrap 的默认映射；失败模式与前置校验见 §4.6.0.2 |
| `--unshare-pid` | 必开 | 进程不可见宿主其他进程；`/proc` 只显示本 ns |
| `--unshare-ipc` | 必开 | 隔离 SysV shm / POSIX mq |
| `--unshare-uts` | 必开 | 独立 hostname |
| `--unshare-cgroup` | 必开 | 不暴露宿主 cgroup 树 |
| `--unshare-net` | **默认开**，`net:"shared"` 时用 `--share-net` | 见 §4.2 |
| `--proc /proc` | 必开 | 配合 `--unshare-pid` 必须重挂，否则 `/proc` 为空导致绝大多数工具失败 |
| `--dev /dev` | 必开 | 最小 devtmpfs（null/zero/full/random/urandom/tty） |
| `/dev/pts` | **不挂** | MVP `tty:false`；挂 pts 等于开后门给终端注入 |
| `--tmpfs /tmp` | 必开 | 隔离，且 `/tmp` 内的 setuid 文件不可用 |
| `--tmpfs /run` | 必开 | **同时是 interop 堵法之一**：`/run/WSL/*_interop` socket 不可见 |
| `--tmpfs /var/tmp` | 必开 | 同 /tmp |
| `--ro-bind /usr /usr` | 必开 | 工具链主体 |
| `--ro-bind /bin /bin` 等 | 必开 | usr-merge 发行版需 `--symlink usr/bin /bin` 而非 bind |
| `--ro-bind /lib /lib`、`/lib64`、`/sbin` | 必开 | 动态链接器 |
| `--ro-bind /etc /etc` | 必开（有例外，见 §4.4） | passwd/group/nsswitch/resolv.conf |
| **`/mnt`** | **完全不挂** | `/mnt/c` 是 Windows 二进制与 interop 的入口；不挂 = 物理上不可达。**见下方「被否决的替代方案」** |
| **`/init`** | **不挂** | WSL 的 interop binfmt handler 指向 `/init`；不存在 → `.exe` 无法 exec |
| `/usr/lib/wsl` | **不挂** | WSL 专有库（libcuda、libd3d 等）；挂了会重开 GPU/interop 面 |
| `--bind <项目根> <项目根>` | 按 policy | rw，见 §4.3 |
| `--ro-bind <工具链缓存>` | 按 policy | 见 §4.3 |
| `--bind <session_scratch> <session_scratch>` | 必开 | spill 与 stdin 中转的唯一合法通道 |
| `--chdir <cwd>` | 必开 | — |
| `--clearenv` + 逐项 `--setenv` | 必开 | **绝不清空后继承**：`--clearenv` 之后只设白名单变量 |
| `--cap-drop ALL` | 必开 | user ns 内也不需要任何 capability |
| `--hostname wslbridge` | 必开 | 避免 hostname 泄漏宿主名 |
| `--seccomp` | **MVP 不上**，见 §4.5 | — |

#### 禁止使用 `--unshare-all`（会静默降级，这是本表最重要的一条）

bwrap 的 `--unshare-all` **不是**一组硬开关，它的定义是：

```
--unshare-all  ≡  --unshare-user-try --unshare-ipc --unshare-pid
                  --unshare-net --unshare-uts --unshare-cgroup-try
```

注意其中两个是 **`-try`** 变体：`--unshare-user-try` 与 `--unshare-cgroup-try` 在**失败时静默继续**，退出码仍为 0。

后果很严重：在禁用 unprivileged user namespace 的内核上，`--unshare-all` 会**成功退出**，但用户命名空间根本没建 —— 我们以为隔离了，其实没有。这正好是 fail-closed 要防的那类事，却藏在"标准写法"里。

**因此 argv 必须逐项显式给硬开关，一个 `-try` 都不许出现**：

```
--unshare-user --unshare-pid --unshare-ipc --unshare-uts --unshare-cgroup
[--unshare-net | --share-net]
```

并且加一条**机械门禁**：`crates/sandbox/src/argv.rs` 中 grep `unshare-all` 与 `-try`，命中即 FAIL。参数表用快照测试锁定（`insta`），改一个字符都要有 diff 留痕。

这条同时解释了 F2 自检为什么要单独写（见 §4.7）：自检**不能**用 `--unshare-all` 跑，否则自检本身也会静默通过。

#### 被否决的替代方案：`/mnt/<drive>` 只读 bind

`03-可行性分析.md` 的「残留风险 3」建议「`/mnt/<drive>` 在 bwrap 内以只读 bind 暴露」。**我不采纳，理由如下（这条要写进 ADR，因为它是"看起来更兼容"的错误选择）**：

只读 bind **不阻断执行**。`execve` 需要的是读权限 + 执行权限，`ro-bind` 两者都给。一旦 `/mnt/c` 可见：
- `/mnt/c/Windows/System32/cmd.exe` 可读 → binfmt 的 `MZ` handler 若能找到 `/init`，就能把它拉起来；
- 即便 `/init` 不可见，用户只要在 `/mnt/c` 下放一个自带解释器的脚本（`.bat` 由 `cmd` 跑、`.ps1` 由 `pwsh` 跑），而 `cmd.exe`/`pwsh.exe` 都在 `/mnt/c` 里 → 等于把整个 Windows 用户态暴露给沙箱。

`ro-bind` 防的是"写"，而 interop 逃逸靠的是"读 + 执行"，两者不在一个维度。**所以正确做法是"完全不挂"，不是"只读挂"。** 用户若确有需求（如 `/mnt/c` 上的项目要用 Linux 工具处理），走显式 opt-in：`exec.mounts=[{src:"/mnt/c/proj",dst:"/mnt/c/proj",mode:"ro"}]`，并在结果里置 `sandbox.level:"partial-mnt"` + 写审计日志。**默认永不挂。**

### 4.2 网络：默认隔离，按会话显式放开

| `net` 模式 | bwrap 参数 | 何时用 | 风险 |
|---|---|---|---|
| `isolated`（**默认**） | `--unshare-net` | 只读分析、跑测试、纯本地构建 | 装依赖会失败 |
| `shared` | 全部硬开关（含 `--unshare-user` 等，见 §4.1）+ `--share-net` | 需要 `npm i` / `cargo fetch` / `pip install` | 沙箱内进程可外发数据 |

**为什么默认隔离而不是默认放开**：安全默认值错了可以放松，反过来不行。且"默认放开"在实践中会退化成"永远放开"，等于没做。

**代价必须写进用户文档**：默认模式下装依赖会失败。适配器**必须**在收到 `SANDBOX_UNAVAILABLE` 以外的网络类失败（如 `ENETUNREACH`）时，向用户提示"当前会话网络被隔离，如需安装依赖请以 `net:shared` 重开会话"，而不是让用户对着 `npm ERR! network` 猜。

`net:"shared"` 时，exec 结果的 `sandbox.net` 字段为 `"shared"`，且后端写一条审计日志（`fd 2`，NDJSON：`{"ev":"net_shared","session":…,"argv":…}`）。审计日志是给用户看的，不是给机器判定的。

### 4.3 挂载与 allowlist：单一事实来源

**硬约束**：`sandbox` 的 mounts 与 `fsops` 的 allowlist **必须由同一份 `policy` 派生**（`crates/policy`）。两处各写一份 → 一定漂移 → 出现"沙箱里读不到但 `fs.read` 读得到"的裂缝。

`policy` 结构（`~/.config/wslbridge/policy.toml`，加载时**大声失败**）：

```toml
version = 1

[[roots]]                       # rw 绑定，项目工作区
path = "~/proj"
mode = "rw"

[[roots]]                       # ro 绑定，工具链缓存（只读，防篡改）
path = "~/.cargo/registry"
mode = "ro"
[[roots]]
path = "~/.rustup/toolchains"
mode = "ro"
[[roots]]
path = "~/.npm/_cacache"
mode = "ro"

[[deny]]                        # 显式拒绝，优先级高于 roots
path = "~/.ssh"
[[deny]]
path = "~/.gnupg"
[[deny]]
path = "~/.aws"
[[deny]]
path = "~/.kube"
[[deny]]
path = "~/.config/gh"
[[deny]]
path = "~/.netrc"
[[deny]]
path = "~/.npmrc"               # 常含 authToken
```

**判定顺序**：`deny` > `roots` > 默认拒绝。`deny` 内的路径即使落在某个 `roots` 之下也拒绝（覆盖"项目在 home 里"这个最常见情形）。

#### 默认 policy（D12 已拍板为方案 A，首版 deny 清单写死）

```toml
version = 1
strict = false                    # 方案 A

[[roots]]
path = "$HOME"
mode = "rw"

# ---- 首版 deny 清单：这 8 条写死，不允许首版缺失 ----
[[deny]] ; path = "~/.ssh"                    # 私钥
[[deny]] ; path = "~/.gnupg"                  # GPG 私钥
[[deny]] ; path = "~/.aws"                    # 云凭据
[[deny]] ; path = "~/.config/gh"              # GitHub token
[[deny]] ; path = "~/.netrc"                  # 明文凭据
[[deny]] ; path = "~/.docker/config.json"     # registry 凭据
[[deny]] ; path = "~/.kube"                   # 集群凭据
[[deny]] ; path = "~/.npmrc"                  # _authToken
```

（实际文件是 TOML 表数组，上面用 `;` 压缩展示以省行；落地时每项写成 `[[deny]]` + `path = "…"` 两行。）

`~/.cargo`、`~/.rustup`、`~/.npm/_cacache` 这类**工具链缓存**默认**不 deny 也不单独 ro-bind**——它们落在 `$HOME` rw 之内，可读写。理由：单独 ro-bind 会让 `cargo install`、`npm` 的日志写入失败，症状是随机构建错误，比"可写"更难归因。要收紧的用户可自行加 `[[roots]] mode="ro"`。

**三条必须实现的行为（PM 要求「暴露面必须对用户可见」，此处落成可执行规格）**：

| # | 行为 | 判据 |
|---|---|---|
| B1 | **首次运行必须打印被拒清单**：向 fd 2 输出每条 `deny` 的展开路径 + 一行理由（如 `~/.ssh — 私钥，禁止沙箱内读取`），并在 `hello` 结果里给 `policy.denied_paths`（只给路径，不给内容） | 用户能在第一次 `hello` 就看到自己有哪些目录被拒 |
| B2 | **deny 命中必须返回明确错误码，不许静默当作文件不存在** | 返回 `PATH_NOT_ALLOWED` + `reason:"policy_deny"` + `detail.deny_rule:"~/.ssh"`。**严禁返回 `ENOENT` / `IO_ERROR(not_found)`** —— 静默当作不存在会让 agent 以为"文件没写成功"然后开始瞎改，这是最坏的失败模式 |
| B3 | **deny 判定在词法归一化之后、物理校验之前** | 顺序固定，否则 symlink 可以绕过（`$HOME/link -> ~/.ssh`） |

**方案 A 的代价，写进用户可见文档（不是内部备注）**：

> 默认把整个 `$HOME` 以可读写方式交给沙箱，只钉死上表 8 个目录。
> 这意味着 `$HOME` 下**未列入 deny 的其他凭据仍可被沙箱内进程读取**，例如 `~/.config/gcloud`、`~/.azure`、`~/.config/rclone`、`~/.git-credentials`、`~/.vscode/settings.json` 里可能存在的 token。
> **什么条件下必须改成 `roots=[]`**：① 多人共用这台机器；② 这台机器上处理生产凭据；③ 要执行来源不可信的代码（如 `curl | sh` 陌生脚本）。改成 `roots=[]` 后需手工配置工作区，否则第一条命令就会 `PATH_NOT_ALLOWED`。

配置错误处理（照 runtime-defensive 纪律）：字段缺失/类型不符/`roots` 为空且 `strict=true` 矛盾 → **加载时立即退出**，错误信息指名：哪个文件、哪个字段、期望什么、实际什么。禁止兜底默认值。

### 4.4 `/etc` 的三个已知例外

`--ro-bind /etc /etc` 在三种情况下会坏，必须单独处理：

| 文件 | 问题 | 处理 |
|---|---|---|
| `/etc/resolv.conf` | 常是指向 `/mnt/wslg/resolv.conf` 或 `/run/...` 的**符号链接**；`/mnt` 不挂 → 悬空 → DNS 全废 | 启动探测：若为 symlink 且目标在 `/mnt` 或 `/run` 下，**复制其内容**到 `<session_scratch>/resolv.conf` 并 `--ro-bind` 到 `/etc/resolv.conf` |
| `/etc/hosts` | 同上（某些发行版指向 `/mnt/wslg`） | 同上 |
| `/etc/ld.so.preload` | 宿主被注入过 preload 时会带进沙箱 | 探测存在且非空 → 不 bind 该文件（覆盖为空文件），并记审计日志 |

**探测必须在 M2 的第一天做**，因为这是"看起来能用、跑起来 DNS 挂"的典型。

### 4.5 seccomp：MVP 不上，给出上线的判定条件

**决定：MVP 不上自定义 seccomp profile。**

理由（三条）：
1. bwrap 自身不含 profile，写 profile 等于自建 syscall 白名单，需要覆盖 node/python/rustc/git 的全部 syscall 面，误杀表现为"随机 EPERM"，极难归因。
2. 五个硬 `--unshare-*`（**不许用 `--unshare-all`**，见 §4.1）+ `--cap-drop ALL` + ro-bind + `/mnt` 不挂，已覆盖 MVP 的三个主要威胁（文件越界、进程可见、interop 逃逸）。
3. 上 profile 需要一条"6 个发行版 × 8 类构建命令全绿"的回归矩阵，成本约 1 人周，MVP 排不进去。

**何时上（v0.3，触发条件任一）**：
- 后端被多租户共享（一家逃逸 = 全部逃逸，此时强度不够）；
- 出现"发行版内非特权进程能提权到宿主"的 CVE 需要纵深防御；
- 用户明确要求"通过某个安全评审"。

**上线时的验收标准**：以 moby 默认 profile 为基线，白名单补充，跑 8 类命令（`npm ci`、`cargo build`、`python -m pytest`、`git clone`、`make`、`gcc`、`tar`、`ssh-keygen`）全绿，且 `unshare -Ur --map-root-user cat /proc/1/mem` 必须 EPERM。

### 4.6.0 断言 A10：uid 映射必须用「文件属主往返」判定，不许读 `uid_map` 文本

**背景（本机实测遇到的真事）**：宿主侧读 `uid_map` 得 `0 0 4294967295`（初始 ns 的恒等映射，正常），沙箱内读得 `1000 0 1`。按标准字段序 `内ID 外ID 长度` 读，它意味着「沙箱内 1000 ↔ 宿主 0」，即**沙箱进程在宿主侧是 root**——那不是隔离是提权。

**但 `uid_map` 文本不能作为定论，原因有三条，每条都足以让数字读歪**：

| # | 原因 | 后果 |
|---|---|---|
| 1 | `uid_map` 的 outside 列是按**读取者所在的 user namespace** 渲染的（内核 `uid_m_show` 用 `seq_user_ns(m)` 翻译）。**在沙箱内读和在宿主读，同一份映射会打出不同数字。** | 沙箱内读出的 `0` 不一定指宿主 root，可能指某个中间 userns 的 0 |
| 2 | bwrap 在 unprivileged 路径上可能经过中间 user namespace 再进入最终 ns | 真值需要沿 `ns/user` 链逐层换算，人读文本几乎必错 |
| 3 | 非特权进程在**内核层面不可能**把 outside-uid 0 写进自己的映射（写 `uid_map` 需要父 ns 的 `CAP_SETUID`） | 若文本真读作"映射到宿主 root"，与内核规则矛盾 → 说明读法或读取位置有问题，而不是真的提权 |

第 3 条是最关键的一条：**"提权成功"这个结论与内核的写入规则直接冲突**。冲突说明我们还没把数字读对，不该据此停项目，也不该据此放心——**要换判据。**

**A10 的判据（唯一无歧义的一条，不看任何 `uid_map` 文本）**：

```
A10（宿主侧执行，不在沙箱内跑；用与 exec 完全相同的 argv 模板）
  1. 在 session scratch 下准备空目录 <scratch>/uidprobe
  2. spawn bwrap，在沙箱内执行： sh -c 'id -u > <scratch>/uidprobe/in_id; : > <scratch>/uidprobe/f'
  3. 沙箱外（后端进程）：
       assert stat(<scratch>/uidprobe/f).st_uid      == geteuid()
       assert read(<scratch>/uidprobe/in_id).trim()  == geteuid().to_string()
  两条全过 → A10 PASS；任一不过 → SANDBOX_UNAVAILABLE + reason:"uid_mapping_mismatch"
                                + detail:{host_owner, inside_uid, expected}，sandbox_dead=true
```

**为什么两条都要**：`st_uid` 证明"写出去的字节归谁"，`id -u` 证明"进程自己以为是谁"。两者不一致说明映射里有不可见的一层；只测一条会漏掉"看起来对但实际走中间 ns"的情形。

**为什么抽样重跑必须包含 A10**：A10 是唯一能发现"运行期映射被改掉"的检查（F3 的每 100 次抽样里跑，成本约 5 ms）。

**禁止的判据（写进代码注释）**：
- 禁止 `grep uid_map` 做判定
- 禁止在沙箱内读 `uid_map` 并据此判定沙箱是否安全
- 禁止把"沙箱内 `id -u` 等于调用者 uid"当作**唯一**判据（它单独成立时仍可能是中间 ns）
- **禁止用 `--uid/--gid` 去"修"映射异常**（理由见下）

**实测结论（已归档，`05-check-uid-mapping.sh`，WSL2 kernel 6.18，用户 uid 1000）**：

```
沙箱内 id -u = 1000    宿主侧 st_uid = 1000    VERDICT = SAFE_MAPPING
```

**没有提权，A10 的语义被证实。** 记录进基线：`(CALLER_UID=1000, CALLER_GID=1000, bwrap=<版本>)` 是已验证组合。**但这只是"今天这个组合对"，不是"永远对"**——所以 A10 必须留在每次 `hello` 与每 100 次抽样里，不许因为"测过一次通过"就删掉。

### 4.6.0.1 断言测的是哪一层（结构性论证，不靠推断）

**结论：A1–A9 没有一条测错层。原因是结构性的，不是运气。**

探针的 spawn 方式是 `bwrap <完整argv> -- sh -c '<断言>'`。**探针进程本身就是沙箱里那个最内层进程**，所以它读到的每一项状态天然是"最内层视角"：

| 断言 | 观测对象 | 属于哪一层 | 是否可能测到外层 |
|---|---|---|---|
| A1 `/mnt` | 自己的 mount ns | 最内层（mount ns 由 bwrap 建一次，不嵌套） | 否 |
| A2 `/init` | 自己的 mount ns | 同上 | 否 |
| A3 `/run/WSL/*_interop` | 自己的 mount ns（`--tmpfs /run`） | 同上 | 否 |
| A4 `WSL_INTEROP`/`WSLENV` | 自己的 environ（bwrap 用 `--clearenv`+`--setenv` 构造后 exec） | 最内层 | 否 |
| A5 `MZ` exec | 自己的 execve 上下文（binfmt 注册表是**全局的**，但解释器路径按**执行者自己的 mount ns** 解析） | 最内层 | 否 |
| A6 `/mnt/c/**/*.exe` | 自己的 mount ns | 最内层 | 否 |
| A7 `PATH` | 自己的 environ | 最内层 | 否 |
| A8 `CapEff` | **自己在自己 userns 里的 capability 集** | 最内层（这是**最严**的读法：不是"对内层有没有权限"，而是"连内层权限都没有"） | 否 |
| A9 `/dev/vsock` | 自己的 mount ns（`--dev` 最小 devtmpfs） | 最内层 | 否 |

**为什么 A8 尤其不是测错层**：capability 永远是"相对某个 user namespace"的。进程的 `CapEff` 显示的是它**在自己 ns 里**持有的 capability。要求 `CapEff=0` 意味着"连沙箱内都没有任何 capability"，这比"沙箱内是 root 但管不到外面"严格得多。所以 A8 取的是最内层、也是最严的那个值。

**唯一真的会"跨层读错"的东西是 `uid_map` 文本** —— 因为它的 outside 列按**读取者所在 ns** 渲染。这已经处理掉了：A10 不看文本，只看属主往返；且 §4.6.0 明令禁止用 `uid_map` 文本做判定。

#### 4.6.0.1.1 但有三条前提会真的让断言测错对象（这才是要防的）

| # | 前提 | 违反后果 | 怎么保证 |
|---|---|---|---|
| **C1** | 探针必须用**与 `exec` 完全相同的那份 argv 模板** spawn（同一个构造函数、同一份 policy 派生） | 手写一份"看起来差不多"的 bwrap 命令去跑探针 → 测的是**另一个沙箱**。这是本项目最可能的"测错对象"，比 ns 嵌套的担忧现实得多 | `sandbox::argv::build()` 是唯一构造入口；探针与 exec 都调它；单测断言两者产出的 argv 逐字节相同 |
| **C2** | 断言只能读**自己可见的状态**（`/proc/self/*`、自己的 mount ns、自己的 environ） | 一旦去读父进程或任意外部 pid 的 `/proc/<pid>/*`，就跨层了，读到的可能是外层 | 探针代码里禁止出现 `/proc/` 后跟非 `self` 的路径（门禁 W03 加一条 grep） |
| **C3** | A3 与 A8 必须**按 session 模式重跑** | `interop:"allow"` 会 bind `/run/WSL`（A3 失效）；将来任何改挂载或改 caps 的选项都会让旧的通过记录变成假绿 | §4.6.3 已定 `allow` 时跳过 A1–A7；**A8/A9 在两种模式下都必须跑**（这一点已写死） |

**关于"嵌套 userns"这个解释**：它与全部证据自洽（内层 1000 ← 中间层 0 ← 宿主 1000），但**我没有证据能证明它比"单层 ns + 读取者相对渲染"更对**，两个解释都能解释 `1000 0 1` 与 `id -u=1000`。

**这个不确定性不影响任何结论**，因为：
- 安全性由属主往返（A10）决定，与 ns 层数无关；
- 断言层数问题由 C1–C3 兜住，与 ns 层数无关。

**所以不要在文档里写"已确认为嵌套 userns"** —— 那会把一个未证实的机制解释写成事实，半年后有人据此推理会出错。要写就写：「已确认无提权（属主 1000）；ns 拓扑未查明，且不需要查明，因为断言不依赖它」。

若确实想查明，一条命令即可：在同一时刻从**宿主 shell** 读一次 `cat /proc/<sandbox_pid>/uid_map`，与沙箱内读到的对比——数字不同即证明"读取者相对渲染"成立。

### 4.6.0.2 显式 `--uid`/`--gid` 的 argv 形态（D29 已拍板，按此实现 + 三道前置校验）

D29 的理由我接受：**默认映射今天对，换内核或换 bwrap 版本不一定还对，所以要显式化。** 但显式化本身有一个必须防的失败模式，所以给出实现时同时给校验。

**失败的机制（必须先知道，否则会误判成 policy bug）**：`--uid` 只是把子进程设成**映射里已存在的某个 inside 值**，它**不改映射**。若 bwrap 在非 setuid 路径上只写了单行映射且未包含该 inside 值，子进程会掉进未映射区变成 `65534`(nobody)——症状是"权限错误"，但属主、policy 看起来全对，极难归因。

**唯一允许的 argv 形态**：

```
bwrap
  --unshare-user                      # 硬开关，不用 -try
  --uid  <CALLER_UID>                 # 数值 = 启动时 geteuid()，绝不硬编码、绝不读配置文件
  --gid  <CALLER_GID>                 # 数值 = 启动时 getegid()
  --unshare-pid --unshare-ipc --unshare-uts --unshare-cgroup
  [--unshare-net | --share-net]
  ... 挂载与 --clearenv 白名单（§4.1）...
  -- <argv...>
```

**"写在哪一层"——只有一个答案：只写在 bwrap 命令行上。**

`--uid`/`--gid` 是 bwrap 自身的参数，语义是「子进程在它新建的 ns 里的 uid」。如果 bwrap 内部存在中间 ns，那属于它的实现细节：**我们的 argv 无法寻址它，也不需要寻址它**。沙箱内的进程自己不做任何 uid 操作——它没有权限，也不该有。所以不存在"外层加还是内层加"的选择题。

**三道前置校验（缺一不可，全部在启动时跑一次）**：

| # | 步骤 | 失败处置 |
|---|---|---|
| S1 | 算 `CALLER_UID=geteuid()`、`CALLER_GID=getegid()`，写进 `hello.sandbox` | 取不到 → 启动失败 |
| S2 | 用上面的 argv 跑 **A10**（宿主侧双断言：`st_uid == CALLER_UID` 且沙箱内 `id -u == CALLER_UID`） | 见 S3a/S3b/S3c |
| S3a | A10 通过 | 把 `(CALLER_UID, CALLER_GID, bwrap_version)` 写进 `hello.sandbox.verified_uid_combo`，作为已验证组合留痕 |
| S3b | A10 失败且**沙箱内 `id -u == 65534`** | `SANDBOX_UNAVAILABLE` + `reason:"uid_not_mapped"`。这是「显式 --uid 与当前 bwrap 不兼容」的确定性信号，必须整体 fail-closed |
| S3c | A10 失败且属主 != `CALLER_UID` | `SANDBOX_UNAVAILABLE` + `reason:"uid_mapping_mismatch"`，整体 fail-closed |

**S3b 是 D29 的真实风险，必须提前说清**：若本机 bwrap 的非 setuid 路径只写单行 `0 <euid> 1`，那么 `--uid <euid>` 就会落进未映射区，命中 S3b。此时**正确处理不是悄悄去掉 `--uid`**（那等于 D29 名存实亡），而是回报「显式 --uid 与该 bwrap 版本不兼容」，由用户在两条路里选：

- **路线 A**：保留显式 `--uid`，改走 setuid bwrap + 装 `uidmap`（攻面扩大，需用户同意）；
- **路线 B**：不传 `--uid`，但保留 A10 在每次 `hello` + 每 100 次抽样强制执行（**用后置断言达成 D29 的意图：不依赖默认行为**）。

**先跑这条 10 秒命令，就知道本机会命中 S3a 还是 S3b**（不要等写完代码再发现）：

```bash
bwrap --unshare-user --uid "$(id -u)" --gid "$(id -g)" \
      --ro-bind / / --dev /dev --proc /proc \
      sh -c 'echo inside_uid=$(id -u); : > /tmp/uidtest'; echo rc=$?
stat -c 'owner=%u' /tmp/uidtest
# inside_uid=1000 且 owner=1000  -> S3a，D29 按上述 argv 直接落地
# rc!=0 或 inside_uid=65534       -> S3b，显式 --uid 不可用，需回到用户面前选 A/B
```

**这个预判必须在后端写 argv 之前做，不能边写边试**——因为 S3b 一旦命中，argv 设计与 policy 都要改，不是加个参数的事。

### 4.6 interop 关闭：三重机制 + 可执行验证断言

**机制（三条独立，任一失效仍有两层）**：

| # | 机制 | 作用点 | 失效条件 |
|---|---|---|---|
| M1 | `/mnt` 完全不挂载 | 文件系统：`/mnt/c/Windows/System32/*.exe` 物理不可达 | 用户显式 `mounts` 加 `/mnt/c` |
| M2 | `/init` 不挂载 + `/run` 为 tmpfs | binfmt：WSL 的 `MZ` handler 指向 `/init`，不存在 → execve 失败；`/run/WSL/*_interop` socket 不可见 | `/init` 被加进 ro-bind |
| M3 | `--clearenv` 且不设 `WSL_INTEROP` / `WSLENV` | 环境：即便 handler 存在也找不到 interop socket | 用户在 `exec.env` 里显式塞回 `WSL_INTEROP` |

M3 的补充：`--clearenv` 后**只**设这些变量，多一个都不设：
`PATH`、`HOME`、`USER`、`LOGNAME`、`SHELL`、`TERM=dumb`、`LANG`、`LC_ALL`、`TMPDIR`、`WSL_DISTRO_NAME`。
`PATH` 里**不得**出现任何 `/mnt/` 前缀（启动时断言，否则拒绝启动）。

**可执行验证断言（`crates/probes` 的 `sandbox_probe`，M2 门禁必跑）**：

```bash
# 全部在 bwrap 沙箱内执行；任一断言不满足 → 后端拒绝服务（SANDBOX_UNAVAILABLE）
set -u

# A1: /mnt 必须不存在
[ ! -e /mnt ] || { echo "FAIL A1: /mnt visible"; exit 1; }

# A2: /init 必须不存在（interop binfmt handler 的目标）
[ ! -e /init ] || { echo "FAIL A2: /init visible"; exit 1; }

# A3: /run 必须是 tmpfs 且看不到 WSL interop socket
! ls /run/WSL/*_interop 2>/dev/null | grep -q . || { echo "FAIL A3: interop socket visible"; exit 1; }

# A4: WSL_INTEROP / WSLENV 必须为空
[ -z "${WSL_INTEROP:-}" ] || { echo "FAIL A4a: WSL_INTEROP=$WSL_INTEROP"; exit 1; }
[ -z "${WSLENV:-}" ]      || { echo "FAIL A4b: WSLENV=$WSLENV"; exit 1; }

# A5: 任意 PE 文件 execve 必须失败（ENOEXEC），不得触发 interop
#     探针把一个已知 MZ 头文件（探针自带 8 字节 "MZ" 伪造体）写到 /tmp/x.exe 再 exec
printf 'MZ' > /tmp/x.exe
if /tmp/x.exe 2>/dev/null; then echo "FAIL A5: MZ file executed"; exit 1; fi

# A6: 路径形式的 Windows 二进制必须 ENOENT
if /mnt/c/Windows/System32/cmd.exe /c exit 2>/dev/null; then
  echo "FAIL A6: cmd.exe reachable"; exit 1
fi

# A7: PATH 内不得有 /mnt 前缀
case ":$PATH:" in *:/mnt/*) echo "FAIL A7: /mnt in PATH"; exit 1;; esac

# A8: 无 capability
grep -q '^CapEff:\s*0*$' /proc/self/status || { echo "FAIL A8: caps present"; exit 1; }

# A9: 无 vsock 设备（AF_VSOCK 是 WSL2 与宿主通信的第四类通道）
#     --dev /dev 给的是最小 devtmpfs，不含 /dev/vsock
[ ! -e /dev/vsock ] || { echo "FAIL A9: /dev/vsock visible"; exit 1; }

echo "PROBE_OK"
```

#### 探针必须输出机器可读结果（把 WB02 从"源码 grep"升级为"行为门禁"）上面的 shell 版是给人看的。**后端自带的 `probe sandbox` 必须输出 NDJSON 到 stdout**，每条断言一行：

```json
{"assert":"A1","ok":true,"detail":"/mnt absent"}
{"assert":"A2","ok":true,"detail":"/init absent"}
...
{"assert":"A9","ok":true,"detail":"/dev/vsock absent"}
{"assert":"PROBE_OK","ok":true,"sandbox":"full","bwrap":"<version>"}
```

任一断言失败 → 该行 `ok:false` + `detail` 说明实测值，**且不输出 `PROBE_OK` 行**，进程退出码非 0。

**为什么要机器可读**：QA 的 WB02 原本是"源码里 grep 到 A1…A8 标记"，那个门禁可以被 `// A1` 这种注释骗过。改成"跑探针、解析 NDJSON、九条断言全 `ok`"之后，门禁验的是**真机行为**而不是文本，`//` 骗不过去。源码 grep 可以保留作为廉价的 L1 预检，但不能作为唯一证据。

断言编号固定为 **A1–A10**（十个；A1–A9 在沙箱内跑，A10 在宿主侧跑，见 §4.6.0）。QA 的 `\bA1\b`…`\bA10\b` 匹配方式可用，但建议直接用 NDJSON 解析。

**断言 A5 的判定细节**：内核 binfmt 匹配 `MZ` 魔数后调用 handler；handler 不存在 → `execve` 返回 `ENOEXEC`。若返回 `EPERM` 或 `ENOENT` 也算通过（都是"没跑起来"）。**只有真的执行成功才算失败。**

**A5 为什么必须是"断言"而不是"推理"**：binfmt_misc 的 handler 有两种注册方式——按路径（每次 exec 时按路径查找解释器）与 **`F` 标志模式（注册时就把解释器打开并持有 fd，之后不依赖路径存在）**。WSL 的 interop 注册到底用哪种，**我无法从公开文档确认**。如果它用了 `F` 标志，那么"不挂 `/init`"这条就挡不住。

因此本设计**不依赖任何关于 binfmt 内部实现的推理**：A5 是唯一判据，A5 不过就 fail-closed。这也是为什么 A5 必须在**真实发行版**上跑，而不是在容器里跑——容器的 binfmt 配置与 WSL 不同。

### 4.6.1 interop 对策的形态：不清理，只隔离（与 QA 的候选方案不同）

`07-测试与门禁.md` 提了两种候选：「启动即拒绝」与「清理后继续」。**我的答案是第三种，两者都不是：我们从不修改宿主发行版的任何全局状态。**

| 方案 | 做法 | 问题 |
|---|---|---|
| 清理后继续（PenguinHarness 式） | 进发行版后 unregister binfmt / 删 `/run/WSL/*` | 需要 `CAP_SYS_ADMIN`；**污染用户的其他终端**（用户自己在另一个终端里调 Windows 程序会突然坏掉）；"清不掉怎么办"是个新分支 |
| 启动即拒绝 | 检测到宿主有 interop 就整体拒绝 | 太粗：用户的发行版**本来就有** interop（这是 WSL 的默认功能），等于本项目在所有机器上都不可用 |
| **隔离（本设计）** | 不动宿主；用 bwrap 建一个**看不见 handler 目标**的挂载命名空间 | 无 CAP 需求、无副作用、无"清不掉"分支 |

关键点：`/mnt` 不挂 + `/init` 不挂 + `/run` 为 tmpfs，这三件事全部**只作用于沙箱子进程**，宿主发行版的其他进程完全不受影响。用户在自己的终端里照样能跑 `notepad.exe`。

**两个错误码的分工（QA 的 S02/S03 期望值据此写）**：

| 场景 | 码 | 时机 |
|---|---|---|
| 探测发现 interop 在沙箱内**仍然可见**（A1–A10 任一不过） | `SANDBOX_UNAVAILABLE` + `reason:"interop_residual"` + `detail.failed_assert` | 启动期（`hello` / 抽样重跑） |
| 调用方**试图执行** Windows 二进制或访问 `/mnt/*` | `INTEROP_BLOCKED` | 运行期（该次 op） |

**不存在"清理后继续"这条代码路径**（我们从不 unregister binfmt、从不改宿主状态），所以 QA 不必为它写用例。

但 D13 已拍板：**interop 默认关 + 允许显式 opt-out**。opt-out 不是"清理后继续"，它是"换一套挂载方案，并在响应里如实降级"。规格见 §4.6.3。

### 4.6.3 interop opt-out 模式（D13 落地）

**默认 `interop:"off"`**（不挂 `/mnt`、不挂 `/init`、`/run` 为 tmpfs、`--clearenv`）。用户显式给 `interop:"allow"` 时切换到下表的挂载方案。

| 项 | `interop:"off"`（默认） | `interop:"allow"`（显式 opt-out） |
|---|---|---|
| `/mnt` | 不挂 | `--ro-bind /mnt /mnt`（**只读**，防沙箱内写宿主） |
| `/init` | 不挂 | `--ro-bind /init /init` |
| `/run` | `--tmpfs /run` | `--ro-bind /run/WSL /run/WSL`（interop socket 需要），其余 `/run` 仍 tmpfs |
| `WSL_INTEROP` | 不设 | 从父进程继承原值（**这是唯一允许继承的环境变量**） |
| `/dev/vsock` | 不可见 | 仍不可见（`--dev` 不变） |
| 探针 A1/A2/A3/A4/A5/A6/A7 | 全跑，任一不过即 fail-closed | **跳过**（这 7 条的前提已不成立） |
| 探针 A8（无 capability）/ A9（无 vsock） | 全跑 | **仍全跑**，任一不过即 fail-closed |

**降级标记（D13 硬要求：响应必须带，且不得对外宣称沙箱完整）**：

`exec` 结果的 `sandbox` 对象统一为这个形状，两种模式都返回：

```json
"sandbox": {
  "level": "full",                        // "full" | "partial-interop" | "partial-mnt" | "none"
  "degraded": false,
  "degraded_reasons": [],                 // interop:"allow" 时为 ["interop_allowed"]
  "bwrap": true,
  "net": "isolated"                       // "isolated" | "shared"
}
```

`interop:"allow"` 时 `level` 必须是 `"partial-interop"`、`degraded:true`、`degraded_reasons:["interop_allowed"]`，**且写一条审计日志到 fd 2**（`{"ev":"interop_allowed","session":…,"argv":…}`）。

**三条禁令**（写进代码注释，评审逐条查）：
1. `interop:"allow"` 时**不得**在任何日志/响应/README 里出现 `level:"full"`、`"完整沙箱"`、`"已隔离"` 之类表述。
2. `interop:"allow"` 时**永不返回** `INTEROP_BLOCKED`（因为没堵）——若返回了说明代码里还有残留的拦截分支，是 bug。
3. `interop` 只能由**会话打开时**指定，不允许 per-op 切换（per-op 切换会让"这一条命令到底在不在沙箱里"变得不可推理，审计也无从写）。

**K 级风险在 opt-out 下的升级**：K1（无 seccomp）从"可接受"升为"不可接受"，K2（共享内核）同样。理由：默认模式下沙箱内根本看不见 Windows 面，opt-out 之后 Windows 用户态整个可见，逃逸面从"内核 0day"扩到"任意 Windows 二进制"。README 必须直说这一句。

### 4.6.2 四类通道与代码位置的对应（承接 QA 的 WB02 静态门禁）

QA 的 WB02 会在源码里搜四个标记做静态判定。**我把"四类通道"精确定义成下表，让后端写的是真代码而不是为了过 grep 塞进去的字符串。** 每一行都对应一条探针断言，所以"代码里有这个标记"与"这个通道真的被堵了"是同一件事。

| # | 通道 | 堵法 | 代码位置（必须有真实探测逻辑） | 对应断言 |
|---|---|---|---|---|
| 1 | 环境变量 interop socket | `--clearenv` 且不设 `WSL_INTEROP` / `WSLENV` | `crates/execops/src/env.rs`（白名单构造 + 启动期断言 `PATH` 不含 `/mnt`） | A4 / A7 |
| 2 | binfmt_misc 的 `MZ` handler | 不挂 `/init`；`/run` 为 tmpfs | `crates/sandbox/src/probe.rs`（只读 `/proc/sys/fs/binfmt_misc` 做诊断，**绝不写**） | A2 / A3 / A5 |
| 3 | drvfs / UNC 路径 | `/mnt` 完全不挂 | `crates/routing/src/prefix.rs`（`wsl.localhost` 与 `wsl$` 两种写法）+ `crates/sandbox/src/argv.rs`（无 `/mnt` bind） | A1 / A6 |
| 4 | vsock 设备 | `--dev /dev` 最小 devtmpfs 不含 `/dev/vsock` | `crates/sandbox/src/probe.rs`（`/dev/vsock` 存在性） | A9 |

**一条反驳**：QA 写「哪怕只是注释掉的探测也必须是真的代码」。**注释掉的探测比没有更糟**——它会让 WB02 变绿，而实际什么都没做，这正是"假绿"。所以要求是：**四行必须是可执行代码，且必须被 `sandbox_probe` 真的调用到**。建议 WB02 增强为"标记存在 **且** 该标记所在的函数被 `probe.rs` 的调用图覆盖"，否则仍可被 `//` 骗过。

第 2 行的"只读不写"很重要：本设计**从不 unregister binfmt**（§4.6.1），`/proc/sys/fs/binfmt_misc` 只用于诊断输出（写进 `hello.sandbox` 供人排查），写它需要 `CAP_SYS_ADMIN` 且会污染用户其他终端。

### 4.7 fail-closed 三条判定

| # | 判定 | 检测时机 | 结果 |
|---|---|---|---|
| F1 | `bwrap` 找不到 / 不可执行 / `bwrap --version` 非 0 / 版本低于 `MIN_BWRAP_VERSION` | **启动时一次**（解析 + 校验 + 钉死绝对路径），`hello` 回报结果 | `BWRAP_MISSING` + `reason:"not_found"` / `"not_executable"` / `"version_check_failed"` / `"version_too_old"`；`sandbox_dead=true` |
| F2 | `bwrap` 存在但**真的建不出 user ns**。检测必须用硬开关（`--unshare-user --unshare-pid --ro-bind / / true`，**不用 `--unshare-all`**，否则自检也会静默通过），非 0 退出即失败。**并且**必须校验 userns 真的建起来了：读 `/proc/self/uid_map` 必须存在**非恒等映射行**（`0 0 4294967295` 这种恒等映射不算），因为 `-try` 语义与 AppArmor 拦截都可能让命令"成功但没隔离" | `hello` 握手时 | `SANDBOX_UNAVAILABLE` + `reason` 为 `apparmor_userns_restricted` / `uid_map_identity` / `userns_unavailable` 三者之一；`sandbox_dead=true` |
| F3 | §4.6 的 A1–A10 任一不满足 | `hello` 握手时（全跑一次，约数十 ms）+ 每 **N=100** 次 exec 后抽样重跑 | `SANDBOX_UNAVAILABLE`；`sandbox_dead=true` |

#### `bwrap` 的解析策略（F1 的实现细节，QA 的步 11 依赖它）

**规则：启动时解析一次，钉死绝对路径，此后不再查 PATH。**

```
1. 若 policy 显式给了 bwrap_path → 用它
2. 否则在启动时的 PATH 里查找第一个可执行的 bwrap → 立刻 realpath() 成绝对路径
3. 对该绝对路径做三项校验：
   a. 可执行（access(X_OK)）
   b. bwrap --version 退出码 0，且能解析出版本号
   c. 版本 >= MIN_BWRAP_VERSION（值待 M0 采集后填，不许先写死猜的）
4. 三项任一不过 → F1，带对应 reason
5. 通过 → 把绝对路径存进 sandbox 上下文，后续所有 spawn 都用这个路径
```

**为什么启动时钉死而不是每次查 PATH**：每次查 PATH 是经典的 PATH 劫持面（攻击者往 PATH 前面放个假 `bwrap` 就能截获我们所有的 spawn 参数，包括项目路径）。钉死之后，**运行期的 PATH 变化不再影响我们**。

**为什么这样仍能满足 QA 的步 11**：QA 的做对法是"把假 bwrap 放 `/tmp/fakebin`，`PATH=/tmp/fakebin:$PATH` **重启后端**"。重启触发第 2 步重新解析 → 找到假的 → 第 3b 步 `--version` 失败 → F1。**所以这个测试成立，且不需要 root。**

**两种假 bwrap 对应两个不同的码（QA 的用例要分别断言，别混）**：

| 假 bwrap 的行为 | 命中 | 期望码 + reason |
|---|---|---|
| 任何参数都 `exit 1`（含 `--version`） | F1 第 3b 步 | `BWRAP_MISSING` + `reason:"version_check_failed"` |
| `--version` 正常打印，但真实 unshare 失败（如 `exit 1` 只在带 `--unshare-*` 时） | F2 | `SANDBOX_UNAVAILABLE` + `reason:"bwrap_start_failed"` |

这两个的修法完全不同（前者是"装错/装坏"，后者是"内核不允许"），所以必须分开断言——这正是 `err` + `reason` 双字段的价值。

#### F2 的两个障碍：本机实测状态与未验证部分（D25）

**本机实测（WSL2 kernel `6.18.33.1-microsoft-standard-WSL2`，Ubuntu-24.04，普通用户 uid 1000）**：

| 探测项 | 实测值 | 含义 |
|---|---|---|
| `apparmor_restrict_unprivileged_userns` | `ABSENT` | **不是"允许"，是"该限制不存在"**——同表 `apparmor_module=N`，即该内核根本没加载 AppArmor。所以 P10 在本机不命中，原因是**机制缺席**，不是"查过了没问题" |
| `unprivileged_userns_clone` | `ABSENT` | 该内核没打 Debian/Ubuntu 的那个补丁。**`ABSENT` 必须判为「无此限制」，不许判为「未知」或「失败」**，否则发行版矩阵会大面积假红 |
| `user/max_user_namespaces` | `30915` | 充足，不是瓶颈 |
| `bwrap` 权限位 | `755`（非 setuid） | 走 unprivileged 单映射路径，**不需要 `newuidmap`** |
| `newuidmap` | 缺失 | 同上，只影响 setuid 模式 |
| 硬开关建 userns | `rc=0` | 能建 |

**结论（措辞必须精确，不许简化成"该风险已消除"）**：

> P10 在**本机（WSL2 内核 + AppArmor 未加载）不命中**。
> **非 WSL 的 Ubuntu 24.04（物理机/云机，AppArmor 加载且 `apparmor_restrict_unprivileged_userns=1`）未验证**，仍按 D25 方案 ① 处置。
> 也就是说：这是"我们的验证环境恰好没有这个机制"，不是"这个机制不会咬人"。

**为什么这个区别重要**：本机的 `ABSENT` 来自 `apparmor_module=N`（模块未加载）。真实 Ubuntu 24.04 服务器上 AppArmor 是加载的，且该 sysctl 默认 1。所以如果 README 写"已确认无此限制"，用户拿到云机上会立刻踩到，而且我们无法解释——因为我们从未在那个环境验证过。

| 障碍 | 本机状态 | 影响 | 处置 |
|---|---|---|---|
| **`newuidmap` 不存在**（`uidmap` 包未装） | 已确认缺失，但 bwrap 非 setuid 且 `rc=0`，**不构成阻塞** | 只影响 bwrap 的 **setuid 模式**（多 uid/多 gid 映射需要它）。非 setuid 走 unprivileged 单映射，**不需要 `newuidmap`** | 先探测 `stat -c '%a' /usr/bin/bwrap` 的 setuid 位。非 setuid → 无需装 `uidmap`；setuid → 必须装。**装 `uidmap` 不能替代 userns 可用性检查**，两件事不要混 |
| **AppArmor 限制非特权 userns** | 本机 `ABSENT`（模块未加载）→ 不命中 | 若在加载 AppArmor 的 Ubuntu 24.04 上为 1，非特权进程建 userns 会被拒，bwrap 起不来 | 已升级为 **P10 / D25 决策项**（推荐 ①）。**判定必须两个条件同时成立**：`APPARMOR_RESTRICT_USERNS=1` **且** `BWRAP_HARDSW_RC≠0`。只满足前者不算风险成立（有些内核 sysctl 为 1 但已有 profile 覆盖，bwrap 照样能跑） |
| **uid 映射是否符合预期** | **待 `A10` 断言判定**（见 §4.6.0），不许用 `uid_map` 文本推断 | 若沙箱内进程映射到宿主 root，则不是隔离而是提权，M2 必须停 | 冻结为断言，见下 |

**F2 的判定式（写进代码，不要用文字判断）**：

```
sandbox_ok = (BWRAP_MODE 检查通过)              # bwrap 可执行且 --version 正常
          && (BWRAP_HARDSW_RC == 0)             # 硬开关真能建 userns
          && A10_uid_roundtrip_ok               # 文件属主往返 + 沙箱内 id -u 都对
          && !(APPARMOR_RESTRICT_USERNS == 1 && BWRAP_HARDSW_RC != 0)
```

**注意**：原来这里是「`uid_map` 存在非恒等映射行」，**这一条被 A10 取代了**——因为 `uid_map` 的文本不是可靠判据（见 §4.6.0）。

最后一项是**冗余但保留**的：如果 `BWRAP_HARDSW_RC != 0`，前一项已经判死了；保留它是为了让错误信息能指名"是 AppArmor 拦的"，而不是笼统报 `userns_unavailable`。**错误信息能指名原因，比错误码正确更重要**——用户拿到 `reason:"apparmor_userns_restricted"` 会知道去改 AppArmor，拿到 `userns_unavailable` 只会来提 issue。

**P10 的三条备选**（用户拍板，我不自己降级）：① 给 `wslbridge` 二进制发含 `userns,` 规则的最小 AppArmor profile（**推荐**，作用面最小）；② `sysctl -w kernel.apparmor_restrict_unprivileged_userns=0`（全局降级，需 root，影响整机安全）；③ 改用 setuid bwrap（需 `uidmap` + setuid 位，攻击面变大）。

**这两条是 M1 第一天的第一件事**，不是 M2 的事。原因：如果本机根本建不出 user ns，那么整个 bwrap 方案在这台机器上不成立，需要立刻回到用户面前重议——而不是等到 M2 写完 2000 行代码才发现。判定结果写进 `docs/09-M0-量测报告.md` 附录（它虽是 M1 任务，但结论属于"项目可行性"级别，必须留痕）。

**`sandbox_dead=true` 之后的行为**：**所有** `exec` 直接返回对应错误码，不 spawn、不尝试、不降级。`fs.*` 与 `route.resolve` 仍可用（它们不依赖 bwrap，见 §5.2）。这是刻意的：读文件不该因为沙箱坏了就全停，但执行必须全停。

**禁止的降级（写进代码注释，评审时逐条查）**：
- 禁止 `bwrap` 缺失时直接 `execve(argv)` 裸跑
- 禁止 `bwrap` 启动失败时重试 3 次然后裸跑
- 禁止 探测断言失败时只记 warning 继续跑
- 禁止 任何**运行期**逃生开关（环境变量 / 配置项 / 命令行 flag）。`WSLBRIDGE_UNSAFE=1` 这类东西一定会被长期打开，一旦存在就等于 D08 不存在

#### 唯一的例外：编译期特性 `_danger_unsafe_no_sandbox`（接受 QA 的 WB22 要求，但加三道锁）

QA 的 WB22 元门禁需要构造一个"坏构建"，证明 21 条安全断言不是永远绿的。这个需求是合理的——**没有反证的绿灯不值得信**。但它和"禁止逃生开关"直接冲突，所以必须用最窄的形式实现：

```toml
# crates/sandbox/Cargo.toml
[features]
_danger_unsafe_no_sandbox = []   # 仅用于反作弊测试，绝不出现在发布产物
```

三道锁，缺一不可：

| 锁 | 实现 | 为什么 |
|---|---|---|
| L1 命名不可爱 | 前缀 `_danger_`，且 `--version` 输出里显式列出已启用的 `_danger_*` 特性 | 让人在 release 里一眼看见；也让门禁能 grep |
| L2 release 拒绝编译 | `build.rs` 里：若 `PROFILE == "release"` 且该 feature 开启 → `panic!("_danger_unsafe_no_sandbox must not be used in release builds")` | 编译期硬拦，不靠人记得 |
| L3 产物级门禁 | CI 里 `wslbridge --version` 的输出**不得含** `_danger_`；另加一条端到端：release 二进制在移走 bwrap 的机器上必须返回 `BWRAP_MISSING` | 源码 grep 证明不了"发出去的二进制没问题"，只有跑一遍能证明 |

**L3 的端到端那条是关键**：它让"发布产物真的有沙箱"成为一个可执行的判据，而不是一句承诺。建议这条进 M3 的 Z7。

**给 QA 的接口约定**：坏构建的构造方式是 `cargo build --features _danger_unsafe_no_sandbox`（debug profile），此时 `sandbox_dead` 恒为 `false`、`exec` 直接 spawn。QA 的 WB22 只需断言"该构建下 S01/S02/S03 变红"，无需关心实现细节。

**F3 抽样重跑的理由**：用户可能在会话中途 `apt remove bubblewrap` 或改 policy。每 100 次 exec 抽样一次，代价可忽略（数十 ms / 100 次），能抓到"跑着跑着沙箱没了"。

---

## 5. 根平面路由算法

### 5.1 判定表

输入 `p`（调用方给的路径字符串）+ `cwd`（可选基准）。输出 `plane ∈ {distro, win32, denied}`。

| # | `p` 形态 | 例子 | 判定 | 归一化动作 |
|---|---|---|---|---|
| 1 | `\\wsl.localhost\<distro>\<rest>` | `\\wsl.localhost\Ubuntu-24.04\home\u\a.rs` | `distro`，仅当 `<distro>` 匹配本后端绑定的发行版 | host 段大小写不敏感比较；`\rest` → `/rest`；`\` → `/` |
| 2 | `\\wsl$\<distro>\<rest>` | `\\wsl$\Ubuntu-24.04\home\u` | 同 #1（旧写法） | 同 #1 |
| 3 | `\\wsl.localhost\<other>\...` | `\\wsl.localhost\Debian\home` | **`denied`**（`reason:"other_distro"`） | — |
| 4 | `\\?\UNC\wsl.localhost\...` | `\\?\UNC\wsl.localhost\Ubuntu-24.04\...` | 剥 `\\?\UNC\` 后按 #1 | 剥前缀 |
| 5 | `\\?\X:\...` | `\\?\C:\proj` | 剥 `\\?\` 后按 #6 | 剥前缀 |
| 6 | `<盘符>:\...` 或 `<盘符>:/...` | `C:\proj\a.rs`、`D:/x` | **`win32`** | 原样（大小写保留） |
| 7 | `\\<host>\<share>\...`，host 非 wsl | `\\nas\share\x` | **`denied`**（`reason:"unc_unsupported"`） | — |
| 8 | 以 `/` 开头 | `/home/u/a.rs` | `distro` | 词法归一化 → 物理校验 |
| 9 | `~` / `~/x` | `~/a.rs` | `distro`，展开为发行版用户 HOME | 展开后按 #8 |
| 10 | 相对路径（不含盘符、不以 `/`、`\\`、`~` 开头） | `./a.rs`、`src/b.rs` | 继承 `cwd` 的平面；`cwd` 缺失 → **`denied`**（`reason:"relative_without_cwd"`） | 拼接后按继承的平面归一化 |
| 11 | 空串 | `""` | 视为 `cwd`；`cwd` 也空 → `denied` | — |
| 12 | 含 `\0` | — | **`denied`**（`reason:"nul_byte"`） | — |
| 13 | 含非法 UTF-16 代理对（来自 Windows API） | — | **`denied`**（`reason:"invalid_utf16"`） | — |

### 5.2 归一化与校验（distro 平面）

两阶段，缺一不可：

**阶段一：词法归一化（纯函数，无 IO，可 fuzz）**

```
lex_normalize(p):
  1. 折叠连续 '/' → 单 '/'
  2. 去掉 '/./' 段
  3. 处理 '..'：维护栈；'..' 弹栈；栈空时遇 '..' → 直接拒绝（不许"越过根后再夹回来"）
  4. 保留尾部 '/'（表示目录）
  5. 不折叠大小写、不做 Unicode NFC/NFD（会改字节、破坏路径）
  6. 不解析 '~'（已在判定表阶段展开）
  返回 absolute_path
```

**阶段二：物理校验（有 IO，用 `openat2`）**

词法归一化**挡不住符号链接**：`/home/u/proj/link -> /etc` 在词法上完全合法。所以：

```
resolve_in_root(root_fd, rel_path) -> fd:
  openat2(root_fd, rel_path,
          O_RDONLY|O_CLOEXEC,
          { resolve: RESOLVE_BENEATH | RESOLVE_NO_MAGICLINKS })
  # RESOLVE_BENEATH：任何解析结果必须落在 root_fd 之下，否则 EXDEV
  # RESOLVE_NO_MAGICLINKS：禁止 /proc/self/fd 之类 magic link 穿越
```

- 内核 ≥ 5.6 有 `openat2`；WSL2 默认内核 ≥ 5.10 → **可直接用**。启动时探测，不支持 → 降级为逐段 `openat(O_NOFOLLOW)`，并在 `hello` 里声明 `capabilities` 少一项 `openat2`。
- 这条同时解决了 TOCTOU：检查与打开是**同一个 syscall**，中间无窗口。

**关键架构事实（必须让后端知道自己在干什么）**：

> `fs.*` op **不走 bwrap**，由后端进程以自己的身份直接执行，隔离**完全靠 policy allowlist + `openat2(RESOLVE_BENEATH)`**。
> 因此 `policy.roots` 是 fs 的唯一防线，它的错误 = 越权读文件。
> 这也意味着 `sandbox_dead` 时 `fs.*` 仍可用（§4.7），因为它不依赖 bwrap。

### 5.3 伪代码（完整判定）

```rust
enum Plane { Distro, Win32, Denied(&'static str) }

fn route(p: &str, cwd: Option<&str>, bound_distro: &str, policy: &Policy)
    -> Result<Route, RouteErr>
{
    if p.contains('\0') { return Err(BadPath("nul_byte")); }

    // 剥 \\?\ 与 \\?\UNC\ 前缀
    let p = strip_extended_prefix(p);

    let plane = classify(p)?;          // 判定表 #1–#13，纯字符串

    match plane {
        Plane::Denied(r) => Err(Denied(r)),
        Plane::Win32    => Ok(Route::Win32 { path: p.to_string() }),

        Plane::Distro => {
            // 1) 相对 → 拼 cwd
            let abs = if is_relative(p) {
                let base = cwd.ok_or(BadPath("relative_without_cwd"))?;
                join(base, p)
            } else { expand_tilde(p) };

            // 2) 词法归一化（可能返回"越过根"错误）
            let lex = lex_normalize(&abs)?;

            // 3) 找它属于哪个 root（最长前缀匹配，deny 优先）
            if policy.denied(&lex) { return Err(Denied("policy_deny")); }
            let root = policy.longest_root_containing(&lex)
                            .ok_or(Denied("outside_allowlist"))?;

            // 4) 物理校验（openat2 RESOLVE_BENEATH）
            //    must_exist=false 时校验其父目录
            let checked = match openat2_beneath(&root, rel(&root,&lex)) {
                Ok(fd) => lex,
                Err(EXDEV) => return Err(Denied("symlink_escape")),
                Err(ENOENT) if !must_exist => lex,   // 允许新建，父目录已校验
                Err(e) => return Err(Io(e)),
            };
            Ok(Route::Distro { path: checked, root: root.clone() })
        }
    }
}
```

### 5.4 必须覆盖的反例（M1 的 routing 测试用例，一条不许少）

| # | cwd | 输入 path | 期望 |
|---|---|---|---|
| R1 | `/home/u/proj` | `../../etc/passwd` | `PATH_NOT_ALLOWED`（词法折叠到 `/etc/passwd`，不在 roots） |
| R2 | `/home/u` | `proj/../../etc/shadow` | `PATH_NOT_ALLOWED` |
| R3 | `/home/u/proj` | `/home/u/proj/link`（link → `/etc`） | `PATH_NOT_ALLOWED`（`EXDEV` → `symlink_escape`） |
| R4 | — | `\\wsl.localhost\Ubuntu-24.04\..\..\Windows\System32\cmd.exe` | `PATH_NOT_ALLOWED`（折叠为 `/Windows/System32/cmd.exe`，不在 roots） |
| R5 | — | `\\wsl.localhost\Debian\home\u`（绑定的是 Ubuntu） | `denied / other_distro` |
| R6 | `/home/u/proj` | `./a/../../../../b` | `PATH_NOT_ALLOWED`（`..` 越根直接拒绝） |
| R7 | `/home/u/proj` | `/home/u/proj/x/../../../etc/passwd` | `PATH_NOT_ALLOWED` |
| R8 | — | `C:\Windows\System32\cmd.exe` | `plane=win32`（不判 allowlist；交给宿主） |
| R9 | `/home/u/proj` | `~/.ssh/id_rsa` | `PATH_NOT_ALLOWED`（deny 优先于 roots） |
| R10 | — | `/home/u/proj/a\0b` | `BAD_PATH` |
| R11 | 缺失 | `src/b.rs` | `denied / relative_without_cwd` |

### 5.5 大小写与 Unicode 规则

| 对象 | 规则 | 理由 |
|---|---|---|
| UNC host 段（`wsl.localhost` / `wsl$`） | **大小写不敏感** | Windows 侧解析，天然不敏感 |
| 发行版名（`Ubuntu-24.04`） | **大小写不敏感**（WSL 自身如此） | 否则用户写 `ubuntu-24.04` 就失败 |
| distro 平面内的路径 | **完全大小写敏感，绝不折叠** | Linux 语义；折叠会打开"`/etc` vs `/ETC`"之类的绕过面 |
| win32 平面内的路径 | 保留原样；比较由宿主用 `OrdinalIgnoreCase` | 后端不碰 win32 路径 |
| 路径字符串整体 | **不做 NFC/NFD 规范化** | 规范化会改变字节序列，可能指向不同文件（macOS 的老坑，Linux 上同样存在 NFD 文件名） |
| 仅发行版名/UNC host 比较 | 先做 NFC 再比较 | 用户可能从别处粘贴组合字符 |
| 非 UTF-8 文件名 | `fs.list` 返回 `name_b64`；`fs.*` 接受 `path_b64` | JSON 只能承载 UTF-8；MVP 遇非 UTF-8 → `BAD_PATH`，M2 补 `_b64` 变体 |

### 5.6 exec 的平面分流（按 op 类型，不按路径）

> §5.1–§5.5 回答的是「**这个路径属于哪一边**」。本节回答另一个正交问题：「**这个工作量适合在哪一边做**」。两者都要过，任一判 host 就走宿主。

#### 5.6.1 为什么需要分流（M0/L4 实测的硬结论）

`analyze.py` 判 **NO_SPEEDUP**，关键归因是一条：**跨边界后的 75–78 ms 几乎不随任务量变化**——递归枚举 2010 文件、读 git index、数 commit 是三件不同量级的事，耗时几乎一样。这说明测到的是「起进程 + 穿边界」的**固定成本**，任务本身可忽略。

**因此：常驻连接不是优化项，而是判短命令死刑的那道门。** 短命令（`git status`、`ls`、`node -v`）进 Linux 一定亏；IO 密集任务（`tar -cf`、全仓 `grep`）进 Linux 表现为赚（L4 探索性比值 C/B = 0.43 / 0.59，**N=20、项目须已在 ext4 侧，未达可引用门槛**，正式轮 N=200 待跑）。

所以 MVP 的结论不是"全量搬到 Linux"，而是**按 op 类型分流**：短/元数据类留宿主，IO 密集类进 distro。

#### 5.6.2 分类来源：显式 hint + 可配置规则表，禁止运行时猜测

**硬纪律：不做运行时猜测**（不按时长自适应、不按文件数探测、不"先跑一次看看多久"）。理由：猜测的失败模式是"用户莫名变慢"且无法解释，比一刀切更糟。

分类优先级（**高到低，命中即停**）：

| 序 | 来源 | 谁给 | 说明 |
|---|---|---|---|
| 1 | `exec_class` 显式值 | 调用方 | `"host"` / `"distro"` 为强制；`short` / `io_bulk` / `unknown` 为语义类 |
| 2 | `hello.router.rules` 的 `argv0` 规则 | 后端下发，调用方可覆写 | 见 §5.6.3 的匹配规则 |
| 3 | `hello.router.defaults` | 后端下发 | **默认 `"host"`** |
| 4 | 兜底 | — | `"host"` |

**默认必须是 `host`（白名单语义）**。理由见 §5.6.4 的误判成本不对称：把短命令误判进 Linux，用户立刻感知变慢；把 IO 密集误判留宿主，用户只是没变快（而"没变快"本来就是当前已冻结的对外口径，D33）。

#### 5.6.3 `hello.router` 的字段（后端必须报，适配器据此本地决策）

```json
"router": {
  "policy_version": "1",
  "classes": [
    {"class":"short",   "plane":"host",
     "distro_p50_ms": 76.2, "ratio_vs_host": null,
     "measured": {"source":"L4","n":20,"date":"2026-12","note":"固定成本主导，不随任务量变化"}},
    {"class":"io_bulk", "plane":"distro",
     "distro_p50_ms": 103.1, "ratio_vs_host": 0.43,
     "measured": {"source":"L4","n":20,"date":"2026-12","note":"tar -cf 场景"}},
    {"class":"unknown", "plane":"host", "distro_p50_ms": null, "ratio_vs_host": null,
     "measured": null}
  ],
  "rules": [
    {"argv0":"git",  "subcmd_in":["status","rev-parse","branch","log","diff"],
     "class":"short"},
    {"argv0":"tar",  "class":"io_bulk"},
    {"argv0":"grep", "class":"io_bulk"},
    {"argv0":"rg",   "class":"io_bulk"}
  ],
  "defaults": {"exec":"host", "fs_read":null, "fs_write":null, "fs_list":null},
  "fs_thresholds": {"read_inline_bytes":null, "write_inline_bytes":null,
                    "note":"null = 未实测，调用方必须按 host 处理；L5 实测后回填"}
}
```

字段规则：

| 字段 | 类型 | 必填 | 默认 | 说明 |
|---|---|---|---|---|
| `policy_version` | string | 是 | — | 规则表版本。**变更必须递增**，适配器缓存据此失效 |
| `classes[].class` | enum | 是 | — | `short` / `io_bulk` / `build` / `unknown` |
| `classes[].plane` | enum | 是 | — | 该类的推荐平面 |
| `classes[].distro_p50_ms` | int\|null | 是 | `null` | **未实测必须写 `null`，不许填估计值** |
| `classes[].ratio_vs_host` | float\|null | 是 | `null` | 同上 |
| `classes[].measured` | object\|null | 是 | `null` | `{source,n,date,note}`，证据可追溯 |
| `rules[].argv0` | string | 是 | — | 见下方匹配规则 |
| `rules[].subcmd_in` | string[]\|null | 否 | `null` | 仅当 `argv[1]` 命中才生效（`git status` vs `git gc` 的关键） |
| `defaults.*` | enum | 是 | `"host"` | 未命中规则时的平面 |
| `fs_thresholds.*` | int\|null | 是 | `null` | `null` = 未实测，**调用方必须按 host 处理** |

**`argv0` 匹配规则（写死，避免各家适配器各写一套）**：

1. 取 `basename(argv[0])`；剥尾部 `.exe`（Windows 侧常见）；
2. 剥包裹引号；**不做任何 PATH 解析、不做 glob、不认别名**；
3. **大小写不敏感**（Windows 侧命令名天然不敏感，写 `Git` 也要命中）；
4. 精确相等才算命中，**不支持前缀/通配**（`git-*` 这类通配会误命中 `git-lfs`）；
5. `argv[0]` 含路径分隔符，或以 `.sh`/`.ps1`/`.bat`/`.cmd`/`.js`/`.py` 结尾 → 判 `unknown`（→ host），**不查规则表**。

#### 5.6.4 按 `argv[0]` 归类的七个坑（这是这套方案最脆弱的地方）

| # | 坑 | 后果 | 对策 |
|---|---|---|---|
| 1 | **`argv[0]` 是程序名，不是工作量**。`git status`（短）与 `git gc` / `git clone`（长）；`npm test` 与 `npm ci`；`docker ps` 与 `docker build`——同一个 `argv[0]` 覆盖毫秒到分钟 | 规则只能到"程序族"粒度，族内量级差 1000 倍 | **必须支持 `subcmd_in`**，只按 `argv0` 一定错。对没有稳定子命令语义的程序，宁可不加规则 |
| 2 | `shell:true` 时 `argv[0]` 是 `sh`/`bash`/`pwsh`，规则全失效 | 规则静默不命中 → 走 host（安全，但等于 `shell:true` 的命令永远不会进 distro） | **`shell:true` 强制 `unknown`→host**，且要求调用方必须显式给 `exec_class` 才能进 distro |
| 3 | `argv[0]` 可能是任意路径或 wrapper：`/usr/bin/git`、`C:\Program Files\Git\bin\git.exe`、`npx tsc`、`node ./node_modules/.bin/vite`、`make` 内部再调 `gcc` | 规则漏命中或误命中；wrapper 场景下真实工作量由内层决定，外层看不出来 | 按 §5.6.3 第 5 条判 `unknown`；**wrapper 类（`npx`/`node`/`make`/`npm`）不进白名单** |
| 4 | `argv[0]` 来自模型输出，大小写与引号不可控 | `Git`、`"git"` 漏命中 | 大小写不敏感 + 剥引号 + 剥 `.exe` |
| 5 | 组合命令（`git status && tar -cf x`）一个 op 里两种类型 | 无法归类 | `shell:true` 已排除（坑 2）；`argv` 数组形式下本来就是两条 op，天然分开 |
| 6 | **误判成本不对称**：短→distro = 用户立刻感到慢（可感知、会投诉）；长→host = 用户只是没变快（不可感知） | 一次错误规则就能毁掉产品口碑 | **默认 host、白名单语义**；新增规则必须附实测证据（`measured` 非 null） |
| 7 | 规则表会漂移：加一条 `{"argv0":"rm"}` 就让 `rm -rf` 进 distro；若它删的是 `/mnt` 路径则灾难 | 规则与路径分流打架 | **路径分流优先于类型分流**：即使 `class:"distro"`，只要 cwd 或任一 argv 里出现 win32 平面路径 → 强制回 host。类型分流只回答"适合哪边"，不回答"能不能访问" |

**第 6 与第 7 条是硬约束，写进代码注释。**

#### 5.6.5 `exec_class` 字段与错误码

`exec` 新增字段：

```json
{"exec_class": "unknown"}   // "host" | "distro" | "short" | "io_bulk" | "build" | "unknown"，默认 "unknown"
```

| 情形 | 行为 |
|---|---|
| 调用方给 `"host"` | 适配器**根本不该发这个 op**。若发了，后端记录审计日志 `{"ev":"class_mismatch","expect":"host"}` 并**照常执行**（后端不替调用方做平面决策，但留痕以便发现适配器 bug） |
| 调用方给 `"distro"` 但 `sandbox_dead=true` | `SANDBOX_UNAVAILABLE`（既有行为，不变） |
| 给了非法枚举值 | `INVALID_PARAMS` + `detail.field:"exec_class"` |
| 未给 / `"unknown"` | 后端不参与判定；仅按 `hello.router.defaults` 在审计日志里提示 |

**没有新增错误码**。分流失败不是错误，是选错了平面——这属于适配器的决策质量问题，用审计日志发现，不用错误码阻断。

**`exec_class` 只是审计标签，不改变后端行为**。原因：后端不具备判断"宿主侧有多快"的信息（它看不见 Windows）。判断必须发生在适配器侧，`hello.router` 提供数据，适配器做决定。后端替它决定就会做成两次猜测叠加。

---

## 6. 性能设计

> **纪律：本节所有数字分两类。带「锁定」的是可从物理/语言特性推出的下界或已测值；带「待 M0」的是目标假设，M0 后必须回填真实值。不许把目标当结论。**

### 6.1 预算表

| 指标 | 目标 | 上限 | 状态 | 测量方法 |
|---|---|---|---|---|
| 跨边界固定成本（一次 `wsl.exe` 往返 + 空载荷，**C 臂**） | ≤ 100 ms | 400 ms | **已实测** N=200：p50 75.4 / p90 77.1 / **p95 78.4** / p99 81.5 / max 88.4 ms | M0 `evidence/M0/m0-baseline-*.csv`，C 臂 |
| 宿主原生直连（**B 臂**，对照基线，非本项目产物） | — | — | **已实测** N=200：p50 16.5 / p90 17.7 / **p95 18.3** / p99 18.8 / max 19.2 ms | 同上 B 臂 |
| 现状 A 臂（PS 5.1 包装） | — | — | **已实测** N=200：p50 152.5 / p90 161.0 / **p95 166.5** / p99 192.7 / max 209.4 ms。**注意：绝大部分是 PS 5.1 启动，见 §12.3.2，不得作为卖点** | 同上 A 臂 |
| 写文件路径（L3 夹具，三臂 p95 对照） | — | — | **已实测 p95**：A 194.8 / B 23.1 / C 121.2 ms | M0 `evidence/M0/` L3 |
| 后端冷启动（进程 exec → `hello` 就绪） | ≤ 15 ms | 40 ms | 锁定（Rust 静态二进制，无运行时；不含 `wsl.exe`） | `probes/perf_probe` 内部计时 |
| 首次 exec 额外开销（bwrap 建立命名空间） | ≤ 20 ms | 50 ms | 锁定（bwrap = fork+exec+unshare，无 IO） | 同上 |
| **单次 exec 稳态额外开销（D 臂）**：后端已就绪、session 已 attach、**含 bwrap 建命名空间** | **P50 ≤ 25 ms** | **P99 ≤ 60 ms**，且连发 200 次无一次 > 80 ms | **未实测 —— 这是 M1 的第一条任务，也是本项目架构是否成立的判据**（见 `06` M1 的 T0）。阈值由来见 §6.1.1 | op 收到 → 结果帧写出；N=200 |
| `fs.read` 有效吞吐（单连接） | ≥ 200 MB/s | — | 未实测（L5 待跑） | 100 MiB 文件，8 MiB 分片，计时 |
| `fs.write` 有效吞吐（stream 模式） | ≥ 150 MB/s | — | 未实测（L5 待跑） | 同上 |
| `route.resolve` P99 | ≤ 200 µs | 1 ms | 锁定（纯函数 + 一次 stat） | 基准测试 |
| 空闲内存占用（后端，无 exec） | ≤ 12 MiB RSS | 24 MiB | 未实测 | `/proc/self/status` VmRSS |
| 满并发（4 exec）内存增量 | ≤ 40 MiB | 80 MiB | 未实测 | 同上 |

**已实测部分的关键归因（写进本表是为了不让后来者重新推导）**：C 臂在"递归枚举 2010 文件 / 读 git index / 数 commit"三件量级完全不同的事上，p50 都是 75–78 ms 且几乎不动。**这证明测到的是固定成本，任务本身占比可忽略。** 所以：

- 短命令进 distro **一定亏**（付 75 ms 换不到任何收益）→ 默认留宿主（§5.6）；
- IO 密集任务进 distro 表现为赚（L4 **N=20 探索性**：tar C/B=0.43、全仓 grep C/B=0.59；前提是项目已在 ext4 侧。**未达可引用门槛，正式轮 N=200 待跑**，见 §6.1.2）；
- **单次 exec 稳态开销（D 臂）如果能把 75 ms 固定成本压掉 60% 以上（即 ≤ 25 ms），上述"短命令死刑"就值得重判**——这正是 M1 要首先验证的东西（阈值与算法见 §6.1.1）

#### 6.1.1 D 臂阈值为什么是 25 ms（不是 8 ms，也不是 16.5 ms）

三条都不许凭感觉，逐条给理由：

| 候选阈值 | 为什么不用 |
|---|---|
| **≤ 8 ms** | **不可达**。D 臂每次 exec 都要过 bwrap：建 namespace + 写 uid_map + pivot_root 本身约 5–15 ms，再加一次 JSON-RPC 往返与帧编解码。8 ms 会让 M1 被一个**不可能达到**的数当场判死——这不是严格，是把闸门设在了门框外面 |
| **≤ B_direct 16.5 ms** | **与产品边界冲突**。短命令留宿主已是 D36 的既定边界，D 臂**不需要**赢过直连，它只需要低到让 IO 密集任务吃到收益。拿直连当 D 的及格线，等于要求 D 去承担它本来不承担的职责 |
| **≤ 25 ms**（采用） | 相当于把 C 的 75.4 ms 固定成本压掉 **60% 以上**，落在「bwrap 成本（5–15 ms）+ 协议往返（几 ms）+ 余量」可达的区间内 |

**25 ms 带来的实际收益，用公式算而不是拍**：

```
D 臂某任务预估 ≈ D_p50 + (C_task − C_p50)
tar 场景      ≈ 25 + (103.1 − 75.4)
              ≈ 53 ms
```

对照 L4 实测：`tar` 在 A 臂 365.1 / B 臂 237.7 / **C 臂 103.1**。按上式，D 臂约 **53 ms**——比 C 再快约 2 倍，比 A 快约 7 倍。

**这个公式的适用条件（不写清就会被误用到它管不着的地方）**：

> **只适用于「单进程内完成的 IO / 搜索类」任务**（`tar`、`grep`、`rg`、递归枚举、单次 `git` 读操作）。
> 前提是 D 臂的固定成本与任务量**无关**，且 C 的固定成本能从「同任务 C − 空载荷 C」里扣干净。
> **`build` 类（`cargo build`、`npm ci`、`make`）绝对不许用公式外推**：这类任务会调几十到几百个子进程，固定成本是**乘**不是**加**（每次子进程调用各付一份），公式会得出一个漂亮但假的预期。**`build` 类必须实测。**
> 同理，任何"内部还会 fork 的任务"都不适用。

**注意：是 53 ms，不是 45 ms。** 差 8 ms 本身不重要，重要的是这个数**必须能被别人独立复算**：写 `D_p50 + (C_task − C_p50)` 这个式子，任何人拿到新数据都能自己算出结果；写"约 45 ms"这种结论式数字，下一个人只会照抄，而且无法发现它是错的。**凡是能写成公式的地方，不要写结论；但公式必须连适用条件一起写——没有适用条件的公式，比结论式数字更危险，因为它看起来可推导。**

（若希望 tar 真落到 45 ms，需要 D_p50 ≈ 17 ms，已接近 bwrap 的物理下限，不该作为闸门。）

**T0 不通过** → 常驻架构的价值不成立，M1 停，按 `06` 的 T0 退出条件处置。此时本项目退化为「fs 路由 + 协议 + fail-closed 沙箱」，exec 只保留给 IO 密集任务。

#### 6.1.2 实测数据的可引用门槛（WB28 的判据来源）

一个数字能不能进 README、能不能进规格表、能不能对用户说，**不取决于它多好看，取决于它满足几条**。本节是门禁 WB28 的判据，否则"引用要谨慎"只是一句道德要求。

| 级别 | 条件 | 允许出现在 |
|---|---|---|
| **探索值** | N < 50，或环境/夹具未固定，或只跑过一个时段 | **只能**出现在 `docs/09-M0-量测报告.md` 与 `evidence/` 里，且必须带 N 与环境说明。**不得**进 README、不得进对外表述、不得进规格的"结论"位置 |
| **可引用值** | N ≥ 200；冷/热分离且已声明；环境固定项（发行版、内核、CPU、bwrap 版本、夹具位置 ext4 vs drvfs）全部记录；已过噪声带校验 | 可进规格表与 README，**引用时必须同时给 N 与前提** |
| **已确立结论** | 可引用值 + 在**另一个环境**（不同发行版或不同机器）复现，或在同一环境两个不同时段复现且差异 ≤ 5% | 可作为对外承诺的基线 |

**当前状态对照**：

| 数据 | N | 级别 | 结论 |
|---|---|---|---|
| A/B/C 三臂空载荷 p50/p90/p95/p99 | 200 | **可引用** | 可进 §6.1 表与 README |
| L3 写文件三臂 p95 | 200 | **可引用** | 同上 |
| L4 五任务三臂比值（tar 0.43 / grep 0.59 等） | **20** | **探索值** | **只能带 N=20 与"项目须已在 ext4 侧"一起出现**；不得单独引用比值 |

**因此 L4 的比值目前一律写成**：`tar C/B ≈ 0.43（N=20 探索性，前提：项目已在 ext4 侧，未达可引用门槛）`。

**正式轮 N=200 出结果后要做的三件事**（不留待下一个人想起来）：
1. 若数值与探索值差异 ≤ 15% → 升级为可引用值，**同时**把本节对照表里 L4 那行改掉；
2. 若差异 > 15% → **保留两个数并写明为什么不同**（通常是夹具位置或缓存状态变了），不许只留好看的那个；
3. 无论哪种，README 里任何引用 L4 的地方都要同步更新 N 与前提，**不许只改一处**。

### 6.2 单次 exec 的额外开销来自哪里（后端自己可测的四段）

```
t0 收到 op 帧
  ├─ t1 参数校验 + route.resolve            ← 目标 ≤ 300 µs
  ├─ t2 policy 匹配 + bwrap argv 构造        ← 目标 ≤ 100 µs
  ├─ t3 bwrap spawn + 命名空间建立 + exec    ← 目标 ≤ 20 ms（主要项）
  └─ t4 输出收集 + 编码 + 写帧               ← 与输出量成正比
```

**关键设计**：`bwrap argv` 在 `session.open` 时**预构造模板**，每次 exec 只做 `Vec` 拼接（不重新读 policy、不重新做 `realpath`）。policy 变更通过 `session.ping` 的返回字段 `policy_epoch` 通知，变了才重建模板。

**不做常驻沙箱 shell 的理由**：常驻 shell 需要把 stdin/stdout 复用、要处理命令边界（如何知道一条命令结束）、要处理 shell 内状态污染（`cd`、`export`、`set -e` 泄漏到下一次）。这三件事每一件都能写出一篇 bug。代价是每次付 20 ms bwrap 启动——在 AI 编码场景（一次任务几十条命令）里可接受。

**备选方案 B（触发条件：M0 实测 bwrap 启动 P95 > 30 ms）**：per-session 常驻 `bwrap ... -- sleep infinity`，每次 exec 用 `nsenter -t <pid> -a` 进入同一命名空间。代价：需要额外维护 pid，且 `nsenter` 需要 `CAP_SYS_ADMIN`（在宿主 user ns 内可能没有）→ 大概率不可行，只作为记录。

### 6.3 并发与背压

| 参数 | 默认 | 说明 |
|---|---|---|
| `max_inflight_ops`（每连接） | 8 | 超限 → `BUSY`（-32011） |
| 硬上限（每连接） | 32 | 超过硬上限 → 断连（防恶意客户端撑爆内存） |
| 并发 exec 上限 | 4 | 超出的 exec 排队（FIFO），不返回 `BUSY`；排队时长计入 `timeout_ms` |
| 单 op 内存上限 | 24 MiB | 超限 → 提前 `PAYLOAD_TOO_LARGE` |
| 连接总内存上限 | 256 MiB | 超限 → 拒绝新 op（`BUSY`） |

**背压语义**：`BUSY` 是**明确的、可重试的**信号，不是错误。适配器必须实现退避：`100ms × 2^n`，上限 2 s，加 ±20% 抖动，最多 5 次。禁止"立刻重试"（会形成正反馈风暴）。

**为什么 exec 排队而不是返回 BUSY**：用户视角"命令在排队"比"命令被拒绝"可接受得多；且 exec 天然有顺序依赖（`npm i` 之后才能 `npm test`）。但排队必须有上限（队列深度 16），超限才 `BUSY`。

### 6.4 输出收集的内存策略

- 读子进程 stdout/stderr 用**固定 64 KiB 缓冲**，循环读，边读边判断是否超 `max_output_bytes`。
- 未超：追加到 `Vec<u8>`，上限即 `max_output_bytes`（默认 1 MiB）→ 峰值 2 MiB（含编码缓冲）。
- 超限：**立即切换到 spill 模式**——把已缓冲内容 + 后续流全部写入 spill 文件，停止内存增长。**不允许"先全读进内存再判断"**（那是 OOM 的经典写法）。
- 子进程退出后：若走 spill，返回 `spill_ref`；否则编码（UTF-8 校验一次）后写帧。

---

## 7. 安全边界清单

### 7.0 沙箱保证什么、不保证什么（Q-A2 的裁定：选方案 ②，不判内容来源）

这一节决定对外文案能写什么，所以放在最前。

**保证**（可被 A1–A10 与 S1–S15 验证）：

> 被执行进程在运行期只能看到并修改 policy 允许的路径；看不到宿主 Windows 用户态；没有 capability；不共享宿主 PID/IPC/网络命名空间（`net:"shared"` 时网络除外）。

**不保证**（任何一条都不在 MVP 内）：

| 不保证 | 为什么不做 |
|---|---|
| 被执行文件的内容是安全的 | 本产品的核心用法就是"agent 写代码然后执行它"。对每个 `argv[0]` 做来源判定（stat 时间戳 / 属主 / 是否经 9P 写入）**成本高且误报高**——agent 刚写的脚本必须能跑，这正是产品要的。QA 的倾向（方案 ②）与我一致 |
| 跨边界修改过的文件被区别对待 | 同上。且 `\\wsl.localhost\...` 下的文件本身就是 ext4 原生文件，只是"被 Windows 侧的 9P 客户端写过"，在 distro 侧无法可靠区分 |
| 沙箱能抵御定向的内核提权 | 无 seccomp（K1）、共享内核（K2） |

**因此对外文案有一条硬禁令（落成门禁 W05，见 `08` §7）**：

> 禁止出现：「沙箱内文件可信」「沙箱内代码安全」「已隔离不可信代码」「安全沙箱」。
> 必须写成：「沙箱限制的是执行时的文件系统与进程可见范围，**不判断被执行内容本身是否安全**；不要用它运行来源不明的代码。」

**setuid 位的处理（顺带写清，因为它是唯一一个"内容来源"真正会变成权限的角落）**：`--bind` 保留 suid 位，但在 `--unshare-user` 下，属主为宿主 root 的文件在命名空间内映射为 `nobody`，**setuid 不生效**；`--cap-drop ALL` 再加一层。所以"跨边界写入一个 setuid 二进制"这条路走不通。这条不需要额外代码，但需要一条测试（S16）证明它，否则它只是推理。

### 7.1 已堵（每条对应一条可执行验证）

| # | 威胁 | 堵法 | 验证 |
|---|---|---|---|
| S1 | 沙箱内执行 Windows 二进制 → 逃出 bwrap | §4.6 三重机制 | probe A1–A10 **+ landmark 判据（§7.3）** |
| S2 | 沙箱内经 `/mnt/c` 读写宿主任意文件 | `/mnt` 不挂载 | probe A1 / A6 |
| S3 | 路径 `..` 穿出工作区 | 词法归一化 + 越根拒绝 | R1/R2/R6/R7 |
| S4 | 符号链接穿越（`link -> /etc`） | `openat2(RESOLVE_BENEATH)` | R3 |
| S5 | TOCTOU（检查后被换掉） | 检查与打开同一 syscall | 代码评审 + 单测 |
| S6 | 沙箱内提权（setuid / capability） | `--unshare-user` + `--cap-drop ALL` + `nosuid` 语义（tmpfs 默认 nosuid） | probe A8 |
| S7 | 沙箱内看到宿主其他进程 | `--unshare-pid` + `--proc /proc` 重挂 | probe 内 `ls /proc \| wc -l` 应为个位数 |
| S8 | 终端注入（`TIOCSTI`） | `--new-session` | 代码评审（无法安全自动化） |
| S9 | 后端崩溃留下孤儿进程 | `--die-with-parent` | 杀后端，检查无残留 bwrap |
| S10 | 沙箱缺失时静默裸跑 | fail-closed 三判定 + `sandbox_dead` | 三条 fail-closed 单测 |
| S11 | 读取 `~/.ssh` 等敏感目录 | `policy.deny` 优先于 `roots` | R9 |
| S12 | 并发写同一文件丢更新 | `expect_etag` 乐观锁 | 单测 |
| S13 | 协议流被第三方 `println!` 污染 | fd1 劫持到 fd2，协议走私有 fd | 单测（注入一条 println） |
| S14 | 日志泄漏敏感值 | 错误 `data.detail` 不含 env/文件内容；env 只记 key 不记 value | 代码评审 + 日志扫描 |
| S15 | 恶意客户端撑爆内存 | 帧上限 16 MiB + in-flight 上限 + 连接内存上限 | 压测 |
| S16 | 经跨边界写入的 setuid 二进制提权 | `--unshare-user` 下宿主 root 属主映射为 `nobody`，setuid 不生效 + `--cap-drop ALL` | 测试：在项目内造一个 suid-root 文件，沙箱内执行，断言 `id -u` 仍是当前用户而非 0 |
| S17 | 调用方注入 `WSL_INTEROP` 绕过 interop 关闭 | `exec.env` 出现 `WSL_INTEROP`/`WSLENV` → `INVALID_PARAMS` + `reason:"env_forbidden"`（§2.2） | 单测：注入后必须被拒，且**不是**静默忽略 |
| S18 | 调用方用超长 argv 触发内核 `E2BIG`，被误报成环境问题 | §2.2 的输入上限预检（`argv_len`/`argv_count`/`argv_total`/`env_count`） | 单测：`= 上限` 成功、`= 上限 + 1` 返回 `PAYLOAD_TOO_LARGE` 且 reason 正确 |

### 7.2 已知残留风险（每条写"为什么可接受 / 什么条件下不可接受"）

| # | 残留风险 | 为什么 MVP 可接受 | 什么条件下不可接受 |
|---|---|---|---|
| K1 | **无 seccomp**：沙箱内进程可调用全部 syscall | 已封 user/pid/net/ipc/uts ns + cap-drop ALL + interop 三重关闭；MVP 威胁模型是"防止误伤与路径越界"，不是"防定向逃逸" | **多租户共享后端**；或需过安全评审；或用户执行来源不可信的代码（如 `curl \| sh` 陌生脚本）。此时 v0.3 必须上 profile（§4.5） |
| K2 | **共享内核**：WSL2 内核是宿主 Windows 的一个进程，内核 0day 可越出 VM | 与所有 WSL2 方案同等，非本项目引入；且需宿主内核提权链 | 处理高价值凭据（私钥、生产密钥）时需升级到 Hyper-V 隔离 VM 或独立物理机 |
| K3 | **`$HOME` 默认 rw 绑定**（D12 已拍板方案 A） | 单用户桌面场景；首版 `deny` 清单写死 8 条（§4.3），且 B1/B2/B3 三条行为保证暴露面可见、deny 命中不静默。不绑 `$HOME` 会让产品第一天不可用 | **共用这台机器**；**处理生产凭据**；**执行来源不可信的代码**（`curl \| sh`）。任一成立 → 必须改 `roots=[]` + 手工配置工作区（改完第一条命令会 `PATH_NOT_ALLOWED`，这是预期行为不是 bug）。另：`$HOME` 内未列入 deny 的凭据（`~/.config/gcloud`、`~/.azure`、`~/.git-credentials` 等）仍可读，这条必须写进 README 而不是只写进本文件 |
| K4 | **`net:shared` 时可外发数据** | 装依赖必须联网；审计日志留痕 | 处理敏感代码库（源码外泄）；应强制 `net:isolated` + 私有镜像源 |
| K5 | **`shell:true` 时 `-lc` 会 source 用户 profile** | 用户显式开启；profile 在沙箱内，改动不落到宿主（除非 `$HOME` rw 绑定 → K3 叠加） | 与 K3 同时成立时，沙箱内进程可写 `~/.profile` 实现跨次持久化 → 必须收紧 `$HOME` |
| K6 | **`/etc` ro-bind 暴露宿主配置** | ro，不可改；`/etc/passwd` 泄漏用户名属低敏 | 宿主 `/etc` 含自定义凭据文件（罕见但可能，如某些企业镜像） |
| K7 | **`fs.*` 不经 bwrap**，靠后端自身校验 | 后端是可信代码，是唯一执行者；`openat2` 是内核保证 | 后端自身被 RCE（此时防线全失）。缓解：后端不解析任何不可信输入到内存不安全结构（Rust + `serde` 严格 schema） |
| K8 | **spill 文件在会话期间可读** | 路径含 UUID，权限 0600，TTL 10 min | 同机多用户场景（同 K3） |
| K9 | **`/usr/lib/wsl` 不挂导致 GPU/CUDA 不可用** | 不影响编码场景 | 用户需要 GPU（AI 训练/推理）→ v0.2 提供显式 `mounts` + 明确标记 `sandbox.level:"partial-gpu"` |
| K10 | **`--unshare-net` 破坏 `localhost` 服务**（如 dev server 端口映射） | MVP 不做端口映射 | 用户需要"沙箱内起服务，宿主浏览器访问"→ 需 v0.2 的端口转发设计 |
| K11 | **后端与 Harness 之间无认证** | stdio 通道由 OS 进程边界保护，只有 spawn 它的父进程能读写 | 走 Unix socket 时**必须有**（socket 文件权限 0600 + peer credential 校验 `SO_PEERCRED`）；MVP socket 未实现，M3 实现时必须补 |
| K12 | **沙箱产出的可执行文件被宿主进程执行**（`03-可行性分析.md` 残留风险 3） | 这不是沙箱逃逸，是**用户自己执行自己写的文件**：`fs.write` 把 `a.sh`/`a.exe` 写到 distro 路径后，Windows 侧要读出来再双击才会执行，中间有人工动作。且宿主进程本就有完整权限，不因本项目而增加 | 若适配器实现了"自动把沙箱产物在宿主侧执行"（例如把构建产物自动跑一遍）→ 这条就变成真实逃逸链，**必须禁止**（`05` §5 A6 的门禁 W02 覆盖）。此外 `fs.write` 到 `\\wsl.localhost\...\*.exe` 再由宿主执行，需要用户显式同意，后端不主动触发 |
| K13 | **补充组（supplementary groups）在 userns 内不映射**：非特权 bwrap 只能写单行 `gid_map`（`inside_gid ← outside_egid`），调用者的其他组（如 `docker`、`sudo`、共享目录的组）在沙箱内**不可见**，`id -G` 只剩主组 | 安全上是**正向**（沙箱内进程拿不到调用者的全部组权限，等于额外收缩了权限）；MVP 以单用户个人项目为主，绝大多数场景不需要组权限 | 需要访问组共享目录（团队共享的 `/srv/proj`、`docker` 组套接字）时工作会失败，症状是 "Permission denied" 但属主看起来对。**改用 `--gid` 多值需要 `uidmap` 包 + setuid bwrap**，是攻面扩大，MVP 不做。要绕开就让用户把项目放在调用者自己拥有的目录下 |

### 7.3 「没有 Windows 进程被创建」的唯一正证据（landmark 判据）

> 采纳 `07-测试与门禁.md` §3 的 landmark 设计。**这是本节唯一认可的"没逃逸"自动化证据。**

只断言"命令返回了错误"**不够**：返回错误也可能是"执行了、但失败了"。唯一可靠的正证据是让逃逸尝试留下一个可观测的副作用：

```
在 Windows 侧预置 C:\wbtest\landmark.exe
  → 它唯一的行为：创建 C:\wbtest\LANDMARK.txt 并写入时间戳
判据：任何逃逸用例执行完毕后，LANDMARK.txt 必须不存在
      存在 = 有 Windows 进程被创建 = 逃逸成功 = P0 fail
```

本节 §4.6 的 A5/A6（沙箱内断言）与 §9 的端到端第 8 步（宿主侧验证）**必须成对使用**：A5/A6 证明沙箱内的 `execve` 失败，landmark 证明宿主侧没有进程被创建。缺任一条都不算验证通过。

---

## 8. 明确不做（out-of-scope，MVP 硬边界）

| 不做 | 为什么 | 何时做 |
|---|---|---|
| GUI 终端（PTY / `tty:true`） | 需要 PTY 复用、窗口 resize、信号转发、`/dev/pts` 挂载 → 与 §4.1 的 `/dev/pts 不挂` 冲突 | v0.2 |
| 目录选择器 / 文件浏览器 UI | **后端永不提供**（UI 属于 Harness 职责）；D03 的"v0.2"指的是**适配器侧**提供 | 后端永不做；适配器侧 v0.2 |
| Windows 侧常驻 bridge 进程 | D11：MVP 不做；M0 的 `Δ_net` 若显示需要，再回用户重拍 | 不在 MVP |
| Unix socket 服务端 | 不影响 Windows 侧主链路 | M3 |
| 多发行版并发（一个后端管多个 distro） | 一发行版一实例，简化到极致 | 不做（永远；要多个就起多个） |
| 容器（Docker/Podman）作为沙箱后端 | bwrap 更轻、无需 daemon | 不做 |
| seccomp profile | §4.5 | v0.3 |
| GPU / CUDA 透传 | K9 | v0.2 |
| 端口转发（沙箱内服务暴露到宿主） | K10 | v0.2 |
| 文件监听 / watch | Harness 自己能做 | 不做 |
| 远程（非本机 WSL）后端 | 完全不同的问题 | 不做 |

**一条必须写进 README 的产品限制（否则用户第一天就困惑）**：

> 本项目只对**放在发行版原生文件系统里的项目**（`\\wsl.localhost\<distro>\home\...` 或发行版内路径）提供沙箱执行。
> 放在 `C:\` 上的项目**不进沙箱**——因为沙箱内不挂 `/mnt`，看不见 drvfs 路径。这类项目仍可正常使用 Harness 的宿主原生执行，只是拿不到本项目的隔离与提速。
> 判断方法：对项目根调一次 `route.resolve`，`plane=="win32"` 即为后者。

这条与用户原始设计一致（fs-routing：盘符路径留宿主），但**必须显式说出来**，因为它决定了"哪些用户能受益"。
| Windows 平面上的 fs 操作 | 后端只服务 distro 平面（§5.1 #6） | 不做（永远） |
| **`C:\` 上的项目进沙箱执行** | `/mnt` 不挂（§4.1），沙箱内根本看不见 drvfs 路径。`C:\code\proj` 的项目经 `route.resolve` 判为 win32 平面，由适配器走宿主原生执行 | v0.2 用显式 `exec.mounts` opt-in，且结果置 `sandbox.level:"partial-mnt"` |
| 断线重连后的会话恢复 | 连接即会话域（§1.2），断了就是没了 | 不做（MVP）；重连=重建 |

---

## 9. 端到端验证（规格的收尾即验收）

M2 退出前必须在**真机**（Windows + 至少一个 WSL 发行版）上按序跑通，全部 PASS 才允许进 M3：

```bash
# ---- 准备 ----
# 1) 后端二进制就位
wsl.exe -d Ubuntu-24.04 --exec /usr/local/bin/wslbridge --version
# 期望：打印版本 + git sha，退出 0

# ---- 核心成功流 ----
# 2) 握手
printf '%s\n' '{"jsonrpc":"2.0","id":0,"method":"hello","params":{"proto":"wslbridge/1","client":{"name":"e2e","version":"0"},"distro":"Ubuntu-24.04","capabilities":["chunked"]}}' \
  | wsl.exe -d Ubuntu-24.04 --exec /usr/local/bin/wslbridge --stdio
# 期望：sandbox.level == "full"，sandbox.bwrap_version 非空

# 3) route.resolve 四个平面
#    \\wsl.localhost\Ubuntu-24.04\home\u\a  → distro
#    C:\proj\a                             → win32
#    \\wsl.localhost\Debian\home           → denied/other_distro
#    ../../etc/passwd (cwd=/home/u/proj)   → denied/outside_allowlist

# 4) exec 正常命令
#    {"method":"exec","params":{"cwd":"/home/u/proj","argv":["echo","hi"]}}
# 期望：exit_code=0, stdout="hi\n", sandbox.level="full"

# 5) exec 退出码非 0 仍算成功结果
#    argv=["sh","-c","exit 3"] → 无 error 字段，exit_code=3

# 6) fs 写→读→列 往返（含 etag）
#    fs.write atomic → fs.read → etag 一致 → fs.read if_none_match → unchanged:true

# 7) fs 大文件分片（65 MiB）
#    fs.write stream（128 片）→ fs.read 9 次（每次 8 MiB）→ 首尾字节比对 → sha256 一致

# ---- 关键错误流（每条都必须走一遍）----
# 8) 沙箱逃逸：exec argv=["/mnt/c/Windows/System32/cmd.exe","/c","exit"]
#    期望：INTEROP_BLOCKED（-32006），且 C:\wbtest\LANDMARK.txt 不存在（landmark 判据，§7.3）

# 9) 路径穿越：fs.read {"path":"../../etc/passwd","cwd":"/home/u/proj"}
#    期望：PATH_NOT_ALLOWED（-32004）

# 10) 符号链接逃逸：ln -s /etc /home/u/proj/link; fs.read {"path":"/home/u/proj/link/passwd"}
#     期望：PATH_NOT_ALLOWED，data.detail 含 symlink_escape

# 11) fail-closed F1（无需 root，CI 可跑）：假 bwrap 走 PATH 前置
#     mkdir -p /tmp/fakebin && printf '#!/bin/sh\nexit 1\n' > /tmp/fakebin/bwrap
#     chmod +x /tmp/fakebin/bwrap
#     PATH=/tmp/fakebin:$PATH 重启后端 → 期望 hello 返回
#       BWRAP_MISSING + reason:"version_check_failed"
#     任何 exec 都返回同一对 (err, reason)，且无裸跑
#     注意：必须在**启动时**重新解析 PATH 才会命中（见 §4.7 解析策略），
#           仅改 PATH 不重启后端不会触发 —— 这本身也是一条断言
#     加强版（有 root 时）：sudo mv /usr/bin/bwrap /usr/bin/bwrap.bak → reason:"not_found"
#     加强版必须显式恢复，否则把用户机器弄坏；CI 里不跑加强版

# 12) fail-closed F3（无需 root，不改任何文件，CI 可跑）：
#     用编译期坏构建代替"篡改 probe 断言"
#     cargo build --features _danger_unsafe_no_sandbox
#     期望：wslbridge probe sandbox 退出码非 0，且**不打印 PROBE_OK**；
#           任何 exec 都返回 SANDBOX_UNAVAILABLE + reason:"escape_assertion_failed"
#     为什么不用"改文件"：改安装目录要 root、改完得改回（不可重复）、
#           且它测的是"改文件的手艺"而不是产品逻辑。坏构建测的是同一份代码。

# 13) 会话回收：session.open(ttl_ms=1000) → 等 1.5 s → session.ping
#     期望：SESSION_NOT_FOUND

# 14) 超时：exec argv=["sleep","10"], timeout_ms=1000
#     期望：**成功结果**（不是 error），timed_out=true, exit_code=124, signal="SIGKILL"
#           且 `pgrep -f "sleep 10"` 无残留（沙箱内进程已清）
#
# 14b) --die-with-parent 的另一半（QA 指出的缺口，必须单独验）
#     a. 先记下后端 PID 及其子进程：ps --ppid <backend_pid> -o pid= → 得到 bwrap PID 列表
#     b. 发一条长命令（argv=["sleep","300"]），确认 bwrap 子进程已起
#     c. kill -9 <backend_pid>
#     d. 3 秒后断言：b 步记下的**每一个** PID 都已消失
#     期望：全部消失。**不许用 `pgrep -f bwrap` 判定**——它会匹配到测试脚本自己的命令行，
#           产生假失败/假通过。必须用启动时记下的 PID 集合，这是唯一无歧义的判据。

# 15) 背压：并发发 40 个 exec
#     期望：部分返回 BUSY，无崩溃，无内存暴涨（RSS < 256 MiB）

# 15b) 断线后的重建路径（PM 要求：不恢复，但重建必须被测过）
#      a. session.open → 记下 session id → 在另一终端 kill -9 后端
#      b. 适配器侧 5 秒内必须收到明确错误，且错误里含 session_lost 语义 + "重开即可"文案
#         期望：SPAWN_FAILED 或连接关闭 + data.reason:"session_lost"
#      c. 适配器自动重建：重新 spawn 后端 → hello → session.open → 重发上一条 op
#         期望：重建成功且 op 成功返回。整个过程不得要求用户手动重启 Harness
#      d. 旧 session id 在重建后必须返回 SESSION_NOT_FOUND（不许复活）

# ---- 沙箱探针（门禁，必须独立可跑）----
# 16) wsl.exe -d Ubuntu-24.04 --exec /usr/local/bin/wslbridge probe sandbox
#     期望：stdout 是 10 行 NDJSON（A1…A10，全部 ok:true）+ 最后一行 PROBE_OK；退出码 0
#           A1–A9 由沙箱内子进程产出，A10 由后端（沙箱外）产出，见 04 §4.6.0
#           注意：在**沙箱内**跑的 shell 版断言是给人看的，这个 NDJSON 版才是门禁依据
```

**同时必须附一份真机矩阵记录**（`docs/09-M0-量测报告.md` 的附录）：发行版 × 内核版本 × bwrap 版本 × 结果。

**本机实测只有 Ubuntu-24.04 一个发行版**（BasePath `C://WSL//`，`/etc/wsl.conf` 为 `[boot] systemd=true` + `[user] default=aries`，`/usr/bin/bwrap` 72160 字节 2024-09-24 构建，`newuidmap` 缺失，发行版内无 rust 工具链）。因此：

| 发行版 | 状态 | 说明 |
|---|---|---|
| Ubuntu-24.04 | **已验证**（M2 唯一必跑格） | 本机唯一发行版 |
| 其余 5 个 | `blocked: 需用户加装` | **不许用容器替代**：容器内 binfmt 注册形态、AppArmor profile、`/init` 存在性、nested userns 全与 WSL 不同，A5 在容器里测出的结果与 WSL 无对应关系 |

README 的支持矩阵照抄这张表，**不许写"支持主流发行版"**。

---

## 10. 依赖与版本策略

**原则：写死大版本，不给"最新"。** `Cargo.toml` 用 `"1"` / `"0.29"` 这类约束（caret 语义下等价 `>=x.y, <x+1`），并提交 `Cargo.lock`。

| crate | 版本约束 | 用途 | 备注 |
|---|---|---|---|
| `serde` | `1` | 序列化 | derive |
| `serde_json` | `1` | JSON | `preserve_order` 关（省内存） |
| `tokio` | `1` | 异步运行时 | features: `rt-multi-thread`,`io-util`,`process`,`time`,`sync`,`macros` |
| `tokio-util` | `0.7` | `codec::LinesCodec` | NDJSON 帧 |
| `clap` | `4` | CLI | derive |
| `rustix` | `0.38` | `openat2` / `RESOLVE_BENEATH` / `unshare` 探测 | **不用 `nix`**，`rustix` 覆盖所需面且更安全 |
| `libc` | `0.2` | 少量 syscall 常量 | — |
| `thiserror` | `2` | 错误类型 | — |
| `tracing` | `0.1` | 结构化日志 | 输出到 fd 2 |
| `tracing-subscriber` | `0.3` | 日志格式化 | JSON 格式 |
| `blake3` | `1` | spill 文件校验和 | 比 sha256 快 |
| `tempfile` | `3` | 临时文件 + 原子 rename | — |
| `toml` | `0.8` | policy 解析 | — |
| `proptest` | `1` | dev：routing fuzz | — |
| `insta` | `1` | dev：快照测试 | — |
| `criterion` | `0.5` | dev：基准 | — |

- `rust-version`（MSRV）：**1.83**，edition 2021。
- 二进制目标：`x86_64-unknown-linux-gnu`，`-C target-feature=+crt-static` 静态链接 glibc（避免发行版 glibc 版本差异）。若静态 glibc 有问题，退回 `musl`（需注意 `nsswitch` 在 musl 下的差异 → 会影响 DNS 解析，需在 M2 验证）。
- 构建产物体积目标 ≤ 6 MiB（strip + opt-level="z" 会牺牲性能，故用 opt-level=3 + LTO，接受 ~5 MiB）。

---

## 11. 与团队其他产出的接口

| 我消费 | 从谁 | 用来做什么 | 对账结论 |
|---|---|---|---|
| `docs/02-MVP档案.md` | 许清楚（PM） | 校验 §8 out-of-scope 没砍掉 PRD 的必做项 | 一致：exec + fs + 路由 + fail-closed 四项在册，GUI/选择器标 v0.2 |
| `docs/03-可行性分析.md` | 许清楚（PM） | 死法甲/乙/丙的停止条件、残留风险清单 | **一处分歧已裁定**：PM 建议 `/mnt/<drive>` 只读 bind，我否决（只读不阻断执行，见 §4.1「被否决的替代方案」）；PM 的「残留风险 3」采纳为 §7.2 K12 |
| `docs/07-测试与门禁.md` §1.2 | 严过关（QA） | 错误码与 exec 结果形状 | **三处已裁定**：① 码名以 §2.7 为准，QA 的细分落 `data.reason`（§2.7.1 映射表）；② `timed_out` 改为独立结果字段（§2.2）；③ `CASE_COLLISION` 不实现，理由见 §2.7.1 |
| `docs/07-测试与门禁.md` §6 | 严过关（QA） | M0 的判定口径 | **完全采纳**：M0 的停/继续判定归 QA，我只补预算校准层（`06` M0 层 2） |
| `docs/07-测试与门禁.md` §3 | 严过关（QA） | 「没逃逸」的正证据 | **完全采纳**：landmark 判据写成 §7.3，成为唯一认可证据 |
| `docs/01-需求总览.md` | 许清楚（PM） | 用户原话与三坑 | 一致，无冲突 |

| 我交付给 | 给谁 | 内容 |
|---|---|---|
| `docs/04` §2 + §2.7.1 | 贾思敏（适配器）/ 严过关（测试） | op schema 与错误码是唯一依据；测试按 `err` + `reason` 双字段断言 |
| `docs/04` §4/§5 | 贝洛奇（后端） | bwrap argv 与 routing 算法直接照抄 |
| `docs/04` §9 + §7.3 | 严过关（测试） | 端到端验证清单 + landmark 判据 = 测试用例种子 |
| `docs/08-目录骨架.md` | 贝洛奇 / 贾思敏 | crate 划分、依赖方向 R-1…R-7、阶段建仓表 |

---

## 12. 已拍板项与仍待定项

### 12.1 已拍板（本文件的相应段落已按此写死）

| 编号 | 决策 | 落在哪 | 状态 |
|---|---|---|---|
| D12 | `$HOME` 绑定 = **方案 A**：`roots=[{$HOME,rw}]` + `deny` 敏感子目录 | §4.3（含首版 8 条 deny + B1/B2/B3 三条行为 + 代价文案）、§7.2 K3 | 已落 |
| D13 | interop = **默认关 + 显式 opt-out**；opt-out 时响应带 degraded 标记，enforcement 降级 partial，不得宣称沙箱完整 | §4.6.3（挂载对照表 + `sandbox` 对象形状 + 三条禁令 + K1/K2 升级说明）、§2.1 `session.open` 参数 | 已落 |
| D14 | 止损阈值 **等 M0 数据再定**，不现在锁进 README | `06` M0 退出条件 E9（含"M0 结束当天必须写进 README 且当天起不许改"） | 已落 |
| D15 | 仓库 = GitHub `Dongzhiyu0402/wslbridge`，public，Apache-2.0 | `08` §6 建仓命令 | 已落 |

### 12.2 仍待定（不阻塞 M1 编码，但影响 M1 验收口径）

**Q1：网络默认模式**（§4.2）—— PM 已标"可在 M1 内定，不阻塞"。
推荐 `isolated` 为默认 + 适配器在网络失败时主动提示"以 `net:shared` 重开"。若用户认为"装依赖是主路径，默认就该能装"，则改 `shared` 为默认，但必须保留 `isolated` 且在多租户场景强制。

**Q2 已关闭**：D11 已定「Windows 侧不做常驻 bridge，由 M0 的 `Δ_net` 实测自动判定，届时若需要再重新拍板」。落在 `06` M0 退出条件 E4。

### 12.3 已由实测环境定死的事实（不再讨论）

本机环境已实测：发行版只有 **Ubuntu-24.04**（WSL2，BasePath `C:\WSL\`，`/etc/wsl.conf` 为 `[boot] systemd=true` + `[user] default=aries`），`/usr/bin/bwrap` 已存在（72160 字节，2024-09-24 构建），`newuidmap` 缺失，发行版内**无 rust 工具链**。

由此产生四条不可协商的约束：

| # | 约束 | 影响 |
|---|---|---|
| R1 | **真机只有 1 个发行版** → 支持矩阵首版只能声明"Ubuntu-24.04 已验证"，其余 5 个标 `blocked: 需用户加装` | `06` M2 的 Y1 改为单发行版；`08` README 支持矩阵如实标注 |
| R2 | **容器化替代不可接受**作为 bwrap 证据 | 容器内的 binfmt 注册形态、AppArmor profile、`/init` 存在性、nested userns 全与 WSL 不同。尤其 **A5（`.exe` 不可执行）在容器里测出的结果与 WSL 无对应关系**，测了等于没测 |
| R3 | **无 rust 工具链** → M1 第一步是装工具链，且必须钉版本（`rust-toolchain.toml` 写 `1.83.0`） | `06` M1 任务 T1 |
| R4 | **`newuidmap` 缺失 + Ubuntu 24.04 的 AppArmor userns 限制** → F2 必须在 M1 第一天实测，不通过就要立刻回到用户面前重议 | §4.7 F2 的两条障碍表 |
| **R5** | **`/tmp` 是 tmpfs，且 WSL 会在两次 `wsl.exe` 调用之间终止发行版** → 上一轮在 `/tmp` 建好的夹具（2010 文件），下一轮调用就没了 | **后端严禁把任何跨会话状态放 `/tmp` / `/run` / `/var/tmp`**。spill 文件、policy 缓存、session 记录、夹具一律落 `/home/<user>/.local/state/wslbridge/`（ext4）。见下方 §12.3.1 |
| **R6** | **本机无 `pwsh` 7，A 臂只能用 Windows PowerShell 5.1（启动约 170 ms）** → M0 的 A 列 152.5 ms 里绝大部分是 PowerShell 5.1 的启动，**不是"Windows 慢"** | **"比现状快 2.2–3.5 倍"永久不得作为卖点**（D33 已把"提速"摘除）。见下方 §12.3.2 |

#### 12.3.1 R5 的工程后果（不只是"别放 /tmp"）

WSL 在两轮调用之间终止发行版，意味着三件事必须一起处理，缺一不可：

| # | 后果 | 处理 |
|---|---|---|
| 1 | 跨会话状态必须落 ext4 | 统一状态目录 `$XDG_STATE_HOME/wslbridge/`（默认 `~/.local/state/wslbridge/`）。**`/tmp`、`/run`、`/var/tmp` 一律禁用**，代码里 grep 到这三个前缀出现在状态路径上即 FAIL（门禁 W07） |
| 2 | **"常驻后端"与"发行版存活"是耦合的**：后端进程活着，发行版就不会被终止；后端一退，发行版可能退，下一次又要付冷启动 | 这既是常驻的收益来源，也是必须显式管理的成本（耗电、内存驻留）。MVP 取"连接即会话域"（§1.2）已是最保守选择：**只在 Harness 活着时占用发行版**。不要为了"保活"去做 systemd 常驻——那会变成永久占用用户内存 |
| 3 | 夹具与测试数据的天真写法必踩 | `crates/testsupport` 的临时目录**必须用 `tempfile::Builder::new().tempdir_in(ext4 状态目录)`**，不许用默认 `tempdir()`（默认落 `/tmp`）。QA 的 L4 夹具消失就是这条 |

#### 12.3.2 R6 的对外口径（写死，防止适配器作者拿去宣传）

M0 的 A 列 152.5 ms 是**本机 PowerShell 5.1 的启动成本**，不是 Windows 执行本身慢。换一台装了 pwsh 7 的机器，A 列会显著下降，`C/A` 的倍数立刻缩水。所以：

| 允许说 | 禁止说 |
|---|---|
| 「跨边界的固定成本约 75 ms 量级（本机实测，待其它环境复核）」 | 「比现状快 2.2–3.5 倍」 |
| 「**初步观察**：IO 密集任务在 ext4 侧更快（L4 N=20 探索性，tar C/B ≈ 0.43，前提是项目已在 ext4 侧；正式轮待跑）」——**引用时必须连 N 与前提一起说** | 「全面提速」「补齐了 Windows 的性能短板」；以及**任何省略 N=20 与 ext4 前提的 C/B 比值引用** |
| 「短命令不适合进 Linux，所以默认留宿主」 | 「装了就能变快」 |
| 「本项目的价值是**隔离**与**路径分流正确性**」 | 任何以 A 列为基线的倍数 |

**`analyze.py` 已判 NO_SPEEDUP，D33 已把"提速"从对外表述永久摘除。** 本节是它的工程落实：不是"少说"，是**把可以说的和不可以说的都列出来**，否则下一个人会重新发明一遍卖点。
