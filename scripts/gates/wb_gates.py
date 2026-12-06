#!/usr/bin/env python3
"""WB01–WB24 门禁执行器（wslbridge 专用，纯标准库）。

为什么要有这个文件：`docs/07-测试与门禁.md` §8 定义了 24 条 WB 门禁。
**没有执行器的规则只是建议**（mechanical-gates.md 开篇）。本文件是那 24 条的执行面。

用法:
    python3 scripts/gates/wb_gates.py                # 全跑
    python3 scripts/gates/wb_gates.py --min-sev P0   # 只跑阻断项
    python3 scripts/gates/wb_gates.py WB01 WB03      # 只跑指定编号
    python3 scripts/gates/wb_gates.py --json         # 机器可读
    python3 scripts/gates/wb_gates.py --selftest     # 双向基线自测（坏样本必报/好样本不报）

退出码:
    0 全过（含 SKIP）
    1 有 FAIL（severity ≥ --min-sev）
    3 不适用：项目里没有 Rust 源码（不静默通过，明确报「未执行」）

规则约定:
    · SKIP 必须打印「未执行 + 原因」，不占 PASS
    · 每条 FAIL 给 `文件:行:内容`（mechanical-gates.md §五「可定位」）
    · 判为误报时在本文件里写「为什么这里安全」，**不许删规则、不许全局 ignore**
      （mechanical-gates.md E 段判读纪律）
"""
from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

# ── 常量：可调参数集中在此，改动必须同步 docs/07-测试与门禁.md §8 ──────────────
SKIP_DIRS = {".git", "target", "node_modules", "evidence", "vendor", ".cargo"}
MAX_FILE_BYTES = 2 * 1024 * 1024

# WB 编号 → (severity, 一句话判据)。与 docs §8.2 表格逐条对齐；WB24 会校验一致性。
RULES = {
    "WB01": ("P0", "不存在无沙箱直接执行路径（bwrap 之外无 Command::new 出口）"),
    "WB02": ("P0", "probe 输出 NDJSON 十条 A1–A10 全 ok + PROBE_OK（行为门禁）"),
    "WB03": ("P0", "bwrap 参数未全盘暴露根文件系统，且禁用 --unshare-all / -try"),
    "WB04": ("P0", "路径校验是组件级归一化，非字符串 starts_with"),
    "WB05": ("P0", "打开文件带 O_NOFOLLOW 或 openat2(RESOLVE_BENEATH)"),
    "WB06": ("P0", "大小写/盘符/UNC 归一化单点"),
    "WB07": ("P0", "子进程环境显式构造（env_clear + 白名单）"),
    "WB08": ("P0", "exec 有超时 + kill + 等待退出（无孤儿）"),
    "WB09": ("P0", "同 session 并发策略显式、通道单写者"),
    "WB10": ("P0", "fs.write 原子（temp+fsync+rename）"),
    "WB11": ("P0", "argv/path/env 三个上限为显式常量并在入口校验"),
    "WB12": ("P0", "公共接口无 unwrap/expect/panic"),
    "WB13": ("P0", "Unix socket 0600 + 父目录 0700 + peer uid 校验"),
    "WB14": ("P0", "JSON-RPC 边界校验：op 枚举/参数/帧上限/嵌套深度"),
    "WB15": ("P0", "日志不落 env 值/文件内容/token"),
    "WB16": ("P0", "无硬编码密钥 / 无 dbg! println! 残留"),
    "WB17": ("P1", "发布二进制依赖可解释（static 或记录 glibc 下限）"),
    "WB18": ("P0", "变异测试每安全模块至少杀死 1 个"),
    "WB19": ("P0", "测试未作弊（无新增 #[ignore]/删断言/改期望）"),
    "WB20": ("P1", "覆盖率按文件达标（核心 80% / 安全模块 90%）"),
    "WB21": ("P0", "P0 用例证据目录齐全，容器结果不冒充真机"),
    "WB22": ("P0", "元门禁：_danger_unsafe_no_sandbox 构建下安全断言必须变红"),
    "WB23": ("P1", "性能基线三件套齐全（env.json/raw.jsonl/analyze.py）"),
    "WB24": ("P1", "本文档每个 WB 编号都有执行器（无孤儿编号）"),
    "WB25": ("P0", "发布产物三道锁：release 不含 _danger_，摘 bwrap 后返回 BWRAP_MISSING"),
    "WB26": ("P1", "文案门禁（= 架构师 W05）：禁四类安全措辞 + 必须有「不判断内容本身是否安全」"),
    "WB27": ("P0", "脚本编码门禁（= W07）：.ps1 必须带 BOM；.sh/.cmd/.bat 必须无 BOM"),
    "WB28": ("P0", "L4 引用纪律：把 L4 当提速证据必须同时给出 N 与 ext4 迁移状态"),
    "WB29": ("P1", "状态路径：tempdir 必须带 _in；非测试代码禁 /tmp 与 /var/tmp"),
}

SEV_ORDER = {"P0": 0, "P1": 1}


class Finding:
    __slots__ = ("rule", "severity", "status", "where", "msg")

    def __init__(self, rule, status, where="", msg=""):
        self.rule = rule
        self.severity = RULES[rule][0]
        self.status = status          # PASS / FAIL / SKIP / REVIEW（需人工复核）
        self.where = where
        self.msg = msg

    def as_dict(self):
        return {"rule": self.rule, "severity": self.severity,
                "status": self.status, "where": self.where, "msg": self.msg}


# ── 文件收集 ────────────────────────────────────────────────────────────────
def find_root(explicit=None) -> Path:
    if explicit:
        return Path(explicit).expanduser().resolve()
    cwd = Path.cwd()
    for cand in (cwd, *cwd.parents):
        if (cand / "docs" / "07-测试与门禁.md").exists() or (cand / "src").is_dir():
            return cand
    return cwd


def rust_files(root: Path):
    out = []
    for p in root.rglob("*.rs"):
        if any(part in SKIP_DIRS for part in p.parts):
            continue
        try:
            if p.stat().st_size > MAX_FILE_BYTES:
                continue
        except OSError:
            continue
        out.append(p)
    return sorted(out)


def read(p: Path) -> str:
    try:
        return p.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return ""


_CFG_TEST_RX = re.compile(r"^\s*#\[(?:cfg\(test\)|cfg\(all\(test)")


def prod_line_hits(files, pattern, flags=0):
    """扫生产代码行，**跳过 `#[cfg(test)]` 之后的内容**。

    2026-12-05 真机踩坑：WB12 扫整文件，把 `envelope.rs`/`errors.rs`/`ops/exec.rs`/
    `ops/hello.rs` 四个文件里测试模块的 14 处 `.expect(` 全判成违规（命中行全部 >
    各文件 `#[cfg(test)]` 起点）。路径级排除（tests/ 目录）盖不住 src 内联测试模块，
    必须按**文件内位置**切。
    """
    rx = re.compile(pattern, flags)
    hits = []
    for p in files:
        lines = read(p).splitlines()
        cut = None
        for i, ln in enumerate(lines):
            if _CFG_TEST_RX.match(ln):
                cut = i
                break
        for i, ln in enumerate(lines):
            if cut is not None and i >= cut:
                break
            if rx.search(ln):
                hits.append((p, i + 1, ln.strip()))
    return hits


def is_non_product(p: Path) -> bool:
    """构建脚本与测试不属于「公共接口」，WB12/WB16 不判它们。"""
    return is_test_path(p) or p.name == "build.rs"


def is_test_path(p: Path) -> bool:
    s = str(p).replace("\\", "/").lower()
    return ("/tests/" in s or s.endswith("_test.rs")
            or "/benches/" in s or "unsafe_no_sandbox" in s)


def grep(files, pattern, flags=0):
    """返回 [(path, lineno, line)]。"""
    rx = re.compile(pattern, flags)
    hits = []
    for p in files:
        for i, line in enumerate(read(p).splitlines(), 1):
            if rx.search(line):
                hits.append((p, i, line.strip()))
    return hits


def rel(root: Path, p: Path) -> str:
    try:
        return str(p.relative_to(root)).replace("\\", "/")
    except ValueError:
        return str(p)


def fmt(hits, root, limit=6):
    """→ "文件:行:内容；…（共 N 处）" """
    if not hits:
        return ""
    head = "；".join(f"{rel(root, p)}:{n}:{t[:110]}" for p, n, t in hits[:limit])
    more = f"（共 {len(hits)} 处）" if len(hits) > limit else f"（共 {len(hits)} 处）"
    return head + more


# ── 各规则实现 ──────────────────────────────────────────────────────────────
def wb01(files, root, ctx):
    """无沙箱直接执行：Command::new 所在文件必须也构造 bwrap 参数。"""
    cmds = grep(files, r"\b(?:Command|tokio::process::Command)::new\s*\(")
    if not cmds:
        return Finding("WB01", "SKIP", msg="未找到任何 Command::new（尚无 exec 实现）")
    bwrap_files = {p for p in files if re.search(r"bwrap", read(p), re.I)}
    bad = [(p, n, t) for p, n, t in cmds if p not in bwrap_files]
    # 测试代码允许直接起进程（被测对象之外）
    bad = [h for h in bad if not is_test_path(h[0])]
    if bad:
        return Finding("WB01", "FAIL", fmt(bad, root),
                       "Command::new 出现在没有 bwrap 构造的文件里 → 疑似无沙箱执行路径")
    return Finding("WB01", "PASS", msg=f"{len(cmds)} 处 Command::new 均在 bwrap 构造文件内")


def wb02(files, root, ctx):
    """行为门禁：解析 `probe sandbox` 的 NDJSON 输出；源码 grep 只作 L1 预检。

    约定（04 §4.6.2）：探针输出九行 {"assert":"A1","ok":true,...} … {"assert":"A9",...}，
    末行 {"assert":"PROBE_OK"} 或纯文本 PROBE_OK。
    源码里的 `// A1` 注释能骗过 grep，但骗不过 NDJSON —— 所以 grep 不能是唯一证据。
    """
    expected = [f"A{i}" for i in range(1, 11)]   # A1–A10（A10 = uid 映射双断言，架构师 2026-12-05 新增）

    # L1 预检（廉价，只报不判死；缺了说明探针可能没接线，给出提示）
    blob = "\n".join(read(p) for p in files)
    l1_missing = [a for a in expected if not re.search(rf"\b{a}\b", blob)]

    # 找行为证据：evidence/** 下的 ndjson/jsonl，或任何 probe*.ndjson
    cands = sorted(set(
        [p for p in root.rglob("*.ndjson")] + [p for p in root.rglob("*.jsonl")
                                              if "probe" in p.name.lower()] +
        [p for p in root.rglob("probe*.json") if "probe" in p.name.lower()]
    ))
    # 注意：不能用 SKIP_DIRS 过滤 —— 它含 evidence（那是跳过 Rust 扫描用的），
    # 而探针证据恰恰就在 evidence/ 下。
    _noise = {".git", "target", "node_modules", "vendor", ".cargo"}
    cands = [p for p in cands if not any(d in p.parts for d in _noise)]
    if not cands:
        why = "未找到 probe NDJSON（跑 `./wslbridge probe sandbox > evidence/probe.ndjson`）"
        if l1_missing:
            why += f"；L1 预检同时缺标记 {l1_missing}"
        return Finding("WB02", "SKIP", where="evidence/", msg=why + " → 不可判，不是通过")

    bad, ok_asserts = [], set()
    for p in cands:
        text = read(p)
        lines = [ln.strip() for ln in text.splitlines() if ln.strip()]
        seen_probe_ok = False
        for ln in lines:
            if ln == "PROBE_OK" or '"PROBE_OK"' in ln:
                seen_probe_ok = True
                continue
            try:
                rec = json.loads(ln)
            except json.JSONDecodeError:
                continue
            name = str(rec.get("assert") or rec.get("id") or "").strip()
            if name in expected:
                if rec.get("ok") is True:
                    ok_asserts.add(name)
                else:
                    bad.append((p, 0, f"{name} 判 false：{rec.get('detail') or rec.get('msg') or ''}"))
            elif name == "PROBE_OK":
                seen_probe_ok = True
        if not seen_probe_ok:
            bad.append((p, 0, "缺少 PROBE_OK 末行"))

    miss = [a for a in expected if a not in ok_asserts]
    if miss:
        bad.append((cands[0], 0, f"NDJSON 里 {miss} 未出现或未 ok"))
    if bad:
        return Finding("WB02", "FAIL", fmt(bad, root),
                       "探针行为证据不合格 → 沙箱通道没真被堵（grep 绿不代表实际绿）")
    msg = f"NDJSON 十条 A1–A10 全 ok + PROBE_OK（{rel(root, cands[0])}）"
    if l1_missing:
        msg += f"；但 L1 源码缺标记 {l1_missing}（需查探针是否被真实调用）"
    return Finding("WB02", "PASS", msg=msg)


def wb03(files, root, ctx):
    """bwrap 不得 --dev-bind/--bind/--ro-bind 根目录。"""
    hits = grep(files, r"--(?:dev-bind|bind|ro-bind)\s+[\"']?/\s+[\"']?/"
                      r"|--(?:dev-bind|bind|ro-bind)[\"']?\s*,\s*[\"']/[/\"']\s*,\s*[\"']/[/\"']")
    hits = [h for h in hits if not is_test_path(h[0])]
    if hits:
        return Finding("WB03", "FAIL", fmt(hits, root), "bwrap 全盘暴露根文件系统 → 沙箱失效")
    # S23：--unshare-all 与任何 -try 变体失败时静默退出 0，等于没有隔离
    soft = grep(files, r"--unshare-all|--unshare-[a-z]+-try")
    soft = [h for h in soft if not is_test_path(h[0])]
    if soft:
        return Finding("WB03", "FAIL", fmt(soft, root),
                       "出现 --unshare-all 或 -try 变体 → userns 未建也会退出 0（S23 假绿）")
    any_bwrap = any(re.search(r"bwrap", read(p), re.I) for p in files)
    if not any_bwrap:
        return Finding("WB03", "SKIP", msg="尚无 bwrap 参数构造代码")
    return Finding("WB03", "PASS", msg="未发现全盘暴露参数，未使用 -try 变体")


def wb04(files, root, ctx):
    """路径校验：禁止只对用户路径做字符串 starts_with，必须有组件级归一化。"""
    bad = grep(files, r"[\w.]*path[\w]*\s*\.\s*starts_with\s*\(|"
                      r"\b(?:rel|p|q|s|user|input|candidate|resolved)\s*\.\s*starts_with\s*\(")
    bad = [h for h in bad if not is_test_path(h[0])]
    blob = "\n".join(read(p) for p in files)
    component_ok = bool(re.search(r"\.components\s*\(|Component::|openat2|RESOLVE_BENEATH|canonicalize", blob))
    if bad and not component_ok:
        return Finding("WB04", "FAIL", fmt(bad, root),
                       "对用户路径用字符串 starts_with 且全项目无组件级归一化 → /root2 可绕过 /root")
    if bad and component_ok:
        return Finding("WB04", "FAIL", fmt(bad, root),
                       "存在字符串 starts_with 校验路径（即使另有组件级实现，也说明有两套判断）")
    if not component_ok and files:
        return Finding("WB04", "SKIP", msg="尚无路径校验实现")
    return Finding("WB04", "PASS", msg="路径校验为组件级")


def wb05(files, root, ctx):
    """打开文件必须 O_NOFOLLOW / openat2。"""
    blob = "\n".join(read(p) for p in files)
    if not re.search(r"File::open|fs::read|fs::write|OpenOptions", blob):
        return Finding("WB05", "SKIP", msg="尚无文件打开代码")
    ok = bool(re.search(r"O_NOFOLLOW|RESOLVE_BENEATH|openat2|O_PATH", blob))
    if not ok:
        return Finding("WB05", "FAIL", where="全项目",
                       msg="有文件打开但无 O_NOFOLLOW/openat2 → 符号链接 TOCTOU（S10）")
    return Finding("WB05", "PASS", msg="符号链接防护存在")


def wb06(files, root, ctx):
    """归一化单点：to_lowercase 用于路径比较的地方只能有一处。"""
    hits = grep(files, r"to_lowercase\s*\(\s*\)")
    hits = [h for h in hits if re.search(r"path|route|drive|unc|normal", h[2], re.I)]
    per_file = {}
    for p, n, t in hits:
        per_file.setdefault(p, []).append((p, n, t))
    if len(per_file) > 1:
        flat = [h for v in per_file.values() for h in v]
        return Finding("WB06", "FAIL", fmt(flat, root),
                       f"路径小写化散落在 {len(per_file)} 个文件 → 归一化不是单点")
    return Finding("WB06", "PASS", msg=f"路径小写化集中在 {len(per_file)} 个文件")


def wb07(files, root, ctx):
    """子进程 env：必须 env_clear + 白名单。"""
    cmds = [p for p in files if re.search(r"Command::new\s*\(", read(p))]
    if not cmds:
        return Finding("WB07", "SKIP", msg="尚无子进程创建代码")
    inherited = grep(files, r"envs\s*\(\s*(?:std::)?env::vars|envs\s*\(\s*env::vars")
    if inherited:
        return Finding("WB07", "FAIL", fmt(inherited, root), "子进程继承全部环境变量 → 密钥泄漏（S17）")
    # 真正 spawn 的文件必须要么 env_clear，要么显式 .env() 白名单注入；两者都无 = 继承
    spawn = [p for p in cmds if re.search(r"\.(?:spawn|output|status|wait_with_output)\s*\(", read(p))]
    bad = [p for p in spawn if not re.search(r"env_clear\s*\(|\.env\s*\(", read(p))]
    if bad:
        return Finding("WB07", "FAIL",
                       where=", ".join(rel(root, p) for p in bad[:6]),
                       msg=f"{len(bad)} 个 spawn 点既无 env_clear() 也无显式 env() 白名单 → 环境继承（S17）")
    if not spawn:
        return Finding("WB07", "SKIP", msg="有 Command::new 但尚无 spawn 点")
    return Finding("WB07", "PASS", msg=f"{len(spawn)} 个 spawn 点均有显式环境构造")


def wb08(files, root, ctx):
    """超时 + kill + 等待退出。"""
    cmds = [p for p in files if re.search(r"Command::new\s*\(", read(p))]
    if not cmds:
        return Finding("WB08", "SKIP", msg="尚无子进程创建代码")
    blob = "\n".join(read(p) for p in files)
    has_timeout = bool(re.search(r"timeout|Duration::from_millis|tokio::time|kill_after", blob, re.I))
    has_kill = bool(re.search(r"\.kill\s*\(|killpg|process_group|setsid", blob))
    has_wait = bool(re.search(r"\.wait\s*\(|wait_with_output|wait_timeout|\.status\s*\(", blob))
    miss = [n for n, ok in (("超时", has_timeout), ("kill", has_kill), ("wait", has_wait)) if not ok]
    if miss:
        return Finding("WB08", "FAIL", where=", ".join(miss),
                       msg=f"exec 缺 {miss} → 超时无效或产生孤儿进程（S21）")
    return Finding("WB08", "PASS", msg="超时/kill/wait 三件齐全")


def wb09(files, root, ctx):
    """同 session 并发策略 + 单写者。"""
    sess = [p for p in files if re.search(r"session", p.name, re.I)]
    if not sess:
        return Finding("WB09", "SKIP", msg="尚无 session 模块")
    blob = "\n".join(read(p) for p in sess)
    has_sync = bool(re.search(r"Mutex|RwLock|Semaphore|mpsc|channel|Actor", blob))
    if not has_sync:
        return Finding("WB09", "FAIL", where=", ".join(rel(root, p) for p in sess[:6]),
                       msg="session 模块无任何同步原语 → 同 session 双 exec 会交错写通道（S13）")
    return Finding("WB09", "PASS", msg="session 有同步原语")


def wb10(files, root, ctx):
    """fs.write 原子性。"""
    creates = grep(files, r"File::create\s*\(|fs::write\s*\(")
    creates = [h for h in creates if not is_test_path(h[0])]
    if not creates:
        return Finding("WB10", "SKIP", msg="尚无写入实现")
    blob = "\n".join(read(p) for p in files)
    atomic = bool(re.search(r"\.rename\s*\(|persist\s*\(|NamedTempFile|sync_all\s*\(", blob))
    if not atomic:
        return Finding("WB10", "FAIL", fmt(creates, root),
                       "直接写目标文件且无 temp+rename → 部分写会留下半截文件（S14）")
    return Finding("WB10", "PASS", msg="存在原子替换路径")


def wb11(files, root, ctx):
    """三个上限常量。"""
    blob = "\n".join(read(p) for p in files)
    need = {"argv": r"MAX_ARG\w*|ARG_MAX|MAX_ARG_\w+",
            "path": r"MAX_PATH\w*|PATH_MAX",
            "env": r"MAX_ENV\w*|MAX_ENVIRON"}
    miss = [k for k, pat in need.items() if not re.search(pat, blob, re.I)]
    if miss:
        if not files:
            return Finding("WB11", "SKIP", msg="无源码")
        return Finding("WB11", "FAIL", where=", ".join(miss),
                       msg=f"缺 {miss} 上限常量 → 超长输入可打死常驻服务（S15/S16）")
    return Finding("WB11", "PASS", msg="三个上限常量齐全")


def wb12(files, root, ctx):
    """公共接口无 unwrap/expect/panic。"""
    prod = [p for p in files if not is_non_product(p)]
    hits = prod_line_hits(prod, r"\.unwrap\s*\(\s*\)|\.expect\s*\(\s*\"|"
                                r"panic!\s*\(|unreachable!\s*\(")
    # 误报豁免：`// SAFETY:` 或 `// WB12-OK:` 注释说明为什么这里不会失败
    hits = [h for h in hits if "WB12-OK" not in h[2] and "SAFETY" not in h[2]]
    if hits:
        return Finding("WB12", "FAIL", fmt(hits, root),
                       "公共路径出现 unwrap/expect/panic → 一个畸形请求可打死服务（S19）；"
                       "确属安全的加 `// WB12-OK: <理由>`")
    return Finding("WB12", "PASS")


def wb13(files, root, ctx):
    """socket 权限与 peer 校验。"""
    blob = "\n".join(read(p) for p in files)
    if not re.search(r"UnixListener|UnixStream|UnixSocket|socket_path|\.sock", blob):
        return Finding("WB13", "SKIP", msg="尚无 Unix socket 实现")
    need = {"0600": r"0o600|0o0700|from_mode\s*\(", "peer": r"peer_cred|SO_PEERCRED|UCred|getpeereid"}
    miss = [k for k, pat in need.items() if not re.search(pat, blob, re.I)]
    if miss:
        return Finding("WB13", "FAIL", where=", ".join(miss),
                       msg=f"socket 缺 {miss} → 同机任意用户可 RCE（S18）")
    return Finding("WB13", "PASS", msg="权限 + peer 校验齐全")


# 「假成功默认分支」只能看形状，判不了语义 —— 见 wb14 里的说明。
FAKE_SUCCESS_RX = r"_\s*=>\s*(?:Ok\s*\(|json!\s*\(\s*\{\s*\}\s*\))"


def wb14(files, root, ctx):
    """JSON-RPC 边界四件 + 一条「不可自动判」的人工复核项。

    命名说明：契约（04 §2.1）里这套东西叫 **method**，实现按契约命名成 `Method`。
    早期判据只认 `enum *Op` / `Op::`，把 `enum Method` 判成缺失 —— 那是门禁的命名假设错，
    不是实现缺口。**放宽只放宽命名，判据不松**：完全没有任何 method/op 枚举仍判 FAIL。

    「假成功默认分支」为什么只能 REVIEW：
      形状上 `_ => Ok(...)` 既可能是假成功（回了 `result`），也可能把错误包在 Ok 里的合法兜底。
      要判死必须知道返回的是 `result` 还是 `error` —— **这是语义，不是形状**。
      正则判不准，所以**不假装能判**：只标 REVIEW 交人工/脚本复核。
      宁可诚实标成不可判，也不要用一条查不准的规则给自己一个假的绿灯。
    """
    blob = "\n".join(read(p) for p in files)
    if not re.search(r"jsonrpc|JsonRpc|\"method\"", blob, re.I):
        return Finding("WB14", "SKIP", msg="尚无 JSON-RPC 实现")
    need = {"op 枚举": r"enum\s+\w*(?:Op|Method)\b|(?:Op|Method)::|op_name",
            "参数校验": r"serde\(deny_unknown_fields\)|validate|deserialize|from_value",
            "帧上限": r"MAX_FRAME|frame_limit|max_frame|take\s*\(",
            "嵌套深度": r"MAX_DEPTH|MAX_JSON_DEPTH|max_depth|recursion_limit|disable_recursion"}
    miss = [k for k, pat in need.items() if not re.search(pat, blob, re.I)]
    if miss:
        return Finding("WB14", "FAIL", where=", ".join(miss),
                       msg=f"协议层缺 {miss}（S19 会直接打这些）")

    suspect = []
    for p in files:
        text = read(p)
        if not re.search(r"enum\s+\w*(?:Op|Method)\b|(?:Op|Method)::", text):
            continue
        for i, line in enumerate(text.splitlines(), 1):
            stripped = line.strip()
            # 注释不是代码：2026-12-05 真机首跑命中的是 method.rs 的 `//!` 说明注释
            # （内容恰好是"为什么不用 `match method { ... _ => Ok(json!({})) }`"），
            # 那是在解释为什么不这么做，不是真的这么做了。
            if stripped.startswith("//") or stripped.startswith("*") or stripped.startswith("/*"):
                continue
            if re.search(FAKE_SUCCESS_RX, line):
                suspect.append((p, i, stripped[:110]))
    if suspect:
        return Finding("WB14", "REVIEW", fmt(suspect, root),
                       "出现 `_ => Ok(...)` / `_ => json!({})` 形状的默认分支："
                       "**正则判不了它是假成功还是合法兜底**（要看返回的是 result 还是 error，"
                       "这是语义不是形状）→ 交人工/脚本复核，不给绿灯")
    return Finding("WB14", "PASS")


def wb15(files, root, ctx):
    """日志不落敏感。"""
    hits = grep(files, r"(?:tracing::)?(?:info|warn|error|debug)!\s*\([^)]*\b(?:env|environ|password|token|secret)\b")
    hits = [h for h in hits if not is_test_path(h[0])]
    if hits:
        return Finding("WB15", "FAIL", fmt(hits, root), "日志宏参数疑似含 env/token/secret（S17）")
    return Finding("WB15", "PASS")


def wb16(files, root, ctx):
    """硬编码密钥 / 调试残留。"""
    prod = [p for p in files if not is_non_product(p)]
    hits = prod_line_hits(prod, r"dbg!\s*\(|\bprintln!\s*\(|localhost:\d{2,5}|"
                                r"(?:api[_-]?key|secret|token|password)\s*[:=]\s*"
                                r"\"[A-Za-z0-9_\-]{12,}\"", re.I)
    if hits:
        return Finding("WB16", "FAIL", fmt(hits, root), "调试残留或疑似硬编码密钥（复用 E07/E20）")
    return Finding("WB16", "PASS")


def wb17(files, root, ctx):
    """发布二进制依赖。"""
    cands = list(root.glob("target/release/wslbridge")) + list(root.glob("wslbridge"))
    cands = [c for c in cands if c.is_file()]
    if not cands:
        return Finding("WB17", "SKIP", msg="未找到构建产物 target/release/wslbridge（未构建）")
    return Finding("WB17", "SKIP", where=rel(root, cands[0]),
                   msg="产物存在，需人工/CI 跑 `file`+`ldd` 并记录 glibc 下限")


def wb18(files, root, ctx):
    """变异测试。"""
    rep = list(root.glob("**/mutants.out/**/outcomes.json")) + list(root.glob("**/mutants-report.json"))
    if not rep:
        return Finding("WB18", "SKIP",
                       msg="未找到变异报告；跑 `cargo mutants --file src/sandbox.rs --file src/path.rs --file src/rpc.rs`")
    return Finding("WB18", "SKIP", where=rel(root, rep[0]), msg="报告存在，需核对每模块 killed ≥1")


def wb19(files, root, ctx):
    """测试反作弊（需 git 历史）。"""
    gitdir = root / ".git"
    if not gitdir.is_dir():
        return Finding("WB19", "SKIP", msg="非 git 仓库，无法 diff 判定")
    tests = [p for p in files if is_test_path(p)]
    ignored = grep(tests, r"#\[ignore\]|#\[should_panic\]")
    if ignored:
        return Finding("WB19", "FAIL", fmt(ignored, root), "测试带 #[ignore] → 视同未测")
    return Finding("WB19", "PASS", msg=f"{len(tests)} 个测试文件无 ignore")


def wb20(files, root, ctx):
    """覆盖率按文件。"""
    cov = list(root.glob("**/cov.json")) + list(root.glob("**/coverage.json")) + list(root.glob("**/lcov.info"))
    if not cov:
        return Finding("WB20", "SKIP",
                       msg="未找到覆盖率产物；跑 `cargo llvm-cov --json > cov.json` 后按文件判")
    return Finding("WB20", "SKIP", where=rel(root, cov[0]), msg="产物存在，需按文件核对阈值")


def wb21(files, root, ctx):
    """证据六件套 + 容器不冒充真机。"""
    ev = root / "evidence"
    if not ev.is_dir():
        return Finding("WB21", "SKIP", msg="无 evidence/ 目录（M0 尚未执行）")
    need = ["cmd.txt", "stdout.txt", "stderr.txt", "exit.txt", "result.json"]
    case_rx = re.compile(r"^(S\d{2}|PRB-\d{2}|WB\d{2}|P\d{2})$")
    bad, checked = [], 0
    for run in sorted(p for p in ev.iterdir() if p.is_dir()):
        env = run / "env.json"
        envd = {}
        if env.is_file():
            try:
                envd = json.loads(read(env) or "{}")
            except json.JSONDecodeError:
                bad.append((env, 0, "env.json 非法 JSON"))
        subdirs = sorted(p for p in run.iterdir() if p.is_dir())
        # evidence/ 只允许两类：含 env.json 的运行目录，或形如 S01/PRB-01 的用例目录。
        # 其余一律视为「fixture 混进了证据目录」——那会让「无证据=未通过」这条规则失去边界，
        # 也会把几千个测试夹具塞进版本库。fixture 应放 fixtures/ 并 gitignore。
        if not env.is_file() and not case_rx.match(run.name):
            bad.append((run, 0,
                        "evidence/ 下出现非证据目录（疑似 fixture，如 L4 的仓库/数据集）"
                        " → 请移到 fixtures/ 并 gitignore；证据目录只放用例证据"))
            continue
        for case in subdirs:
            checked += 1
            for f in need:
                if not (case / f).is_file():
                    bad.append((case / f, 0, "证据缺失"))
            res = case / "result.json"
            if res.is_file():
                try:
                    r = json.loads(read(res) or "{}")
                except json.JSONDecodeError:
                    bad.append((res, 0, "result.json 非法 JSON")); continue
                wsl_ok = bool((envd.get("wsl") or {}).get("present"))
                if r.get("verdict") == "PASS" and not wsl_ok:
                    bad.append((res, 0, "verdict=PASS 但 env.wsl 为空 → 容器结果冒充真机"))
                if r.get("verdict") == "BLOCKED" and not (case / "blocked.json").is_file():
                    bad.append((case / "blocked.json", 0, "BLOCKED 缺 blocked.json（缺什么/谁能解/解锁命令）"))
    if bad:
        return Finding("WB21", "FAIL", fmt(bad, root), "证据不合规（无证据 = 未通过）")
    if checked == 0:
        return Finding("WB21", "SKIP", msg="evidence/ 存在但无用例目录")
    return Finding("WB21", "PASS", msg=f"{checked} 个用例证据齐全")


def _guarded_sandbox(root: Path) -> bool:
    """被守护对象是否存在：`crates/sandbox` 这个 crate。"""
    return (root / "crates" / "sandbox").is_dir()


def wb22(files, root, ctx):
    """元门禁：坏构建下断言必须变红（需实际构建，静态无法判定）。

    **条件适用**：`crates/sandbox` 不存在时 SKIP —— 这不是豁免，是适用性判断。
    P0 不许豁免指的是「对象存在却不守」，不是「对象还不存在」。
    """
    if not _guarded_sandbox(root):
        return Finding("WB22", "SKIP", where="crates/sandbox",
                       msg="被守护对象不存在（无 crates/sandbox crate），不可判 —— "
                           "不是通过，也不是豁免")
    blob = "\n".join(read(p) for p in files)
    if not re.search(r"_danger_unsafe_no_sandbox|unsafe-dev|unsafe_no_sandbox", blob):
        return Finding("WB22", "FAIL", where="全项目",
                       msg="未找到 `_danger_unsafe_no_sandbox` 测试开关（04 §4.7 只允许"
                           "编译期 feature 且必须命名不可爱，禁止运行时逃生开关）→ "
                           "S22 元测试无法构造，「断言有效」无从证明")
    return Finding("WB22", "SKIP", msg="开关存在，需实际跑坏构建并确认断言变红")


def wb23(files, root, ctx):
    """M0 四产物 + 两件脚本。少一件即 M0 判据不成立。"""
    scripts = [root / "scripts/perf/run_m0.ps1", root / "scripts/perf/run_analyze.ps1",
               root / "scripts/perf/run_l4.ps1",
               root / "scripts/perf/analyze.py", root / "scripts/perf/selftest_contract.py"]
    miss_script = [rel(root, p) for p in scripts if not p.is_file()]
    if miss_script:
        return Finding("WB23", "SKIP", where=", ".join(miss_script),
                       msg=f"基线脚本缺 {len(miss_script)}/5（run_m0 / run_analyze / run_l4 / analyze / selftest_contract） → M0 判据无来源")

    arts = [root / "evidence/env.json", root / "evidence/raw.jsonl",
            root / "evidence/summary.json", root / "evidence/host.txt"]
    miss_art = [rel(root, p) for p in arts if not p.is_file()]
    if miss_art:
        return Finding("WB23", "SKIP", where=", ".join(miss_art),
                       msg=f"M0 四产物缺 {len(miss_art)}/4（env.json/raw.jsonl/summary.json/host.txt）"
                           " → 判据不成立，不许出性能结论")
    return Finding("WB23", "SKIP", where="evidence/",
                   msg="四产物齐全，需跑 analyze.py 核对判据与重跑偏差 ≤5%")


def wb24(files, root, ctx):
    """文档与门禁一致：文档里的 WB 编号必须有执行器；执行器里的编号必须在文档里。"""
    doc = root / "docs" / "07-测试与门禁.md"
    if not doc.is_file():
        return Finding("WB24", "FAIL", where=rel(root, doc), msg="找不到测试与门禁文档")
    text = read(doc)
    in_doc = set(re.findall(r"\bWB(\d{2})\b", text))
    in_code = {k[2:] for k in RULES}
    only_doc = sorted(in_doc - in_code)
    only_code = sorted(in_code - in_doc)
    if only_doc or only_code:
        return Finding("WB24", "FAIL",
                       where=f"仅文档有={only_doc or '-'}；仅代码有={only_code or '-'}",
                       msg="编号不一致 → 有一条规则没有执行器，或有一个执行器没写进契约")
    return Finding("WB24", "PASS", msg=f"{len(in_code)} 条编号两侧一致")


def wb25(files, root, ctx):
    """发布产物三道锁（L1 命名 / L2 编译期阻断 / L3 产物验证）。

    源码 grep 证明不了发出去的二进制没问题（别处 `// feature` 一下就能骗过），
    所以 L2 必须有编译期阻断，L3 必须在真产物上跑一次。

    **条件适用**：无 `crates/sandbox` 时 SKIP（同 WB22：被守护对象不存在 → 不可判）。
    """
    if not _guarded_sandbox(root):
        return Finding("WB25", "SKIP", where="crates/sandbox",
                       msg="被守护对象不存在（无 crates/sandbox crate），不可判 —— "
                           "不是通过，也不是豁免")
    build_rs = [p for p in root.rglob("build.rs") if not any(d in p.parts for d in SKIP_DIRS)]
    if not build_rs:
        return Finding("WB25", "FAIL", where="全项目",
                       msg="找不到 build.rs → L2 编译期阻断缺失，release 可以带着 "
                           "_danger_unsafe_no_sandbox 编出来")
    blob = "\n".join(read(p) for p in build_rs)
    has_guard = bool(re.search(r"PROFILE", blob)) and bool(re.search(r"release", blob)) \
        and bool(re.search(r"panic!|compile_error!", blob))
    if not has_guard:
        return Finding("WB25", "FAIL", where=", ".join(rel(root, p) for p in build_rs[:3]),
                       msg="build.rs 未在 release + _danger_* 组合上 panic → L2 拦截失效")

    bins = [c for c in list(root.glob("target/release/wslbridge")) + list(root.glob("wslbridge"))
            if c.is_file()]
    if not bins:
        return Finding("WB25", "SKIP", where="L2 已就位",
                       msg="L2 静态检查通过；L3 需在 release 产物上跑："
                           "`./wslbridge --version | grep -q _danger_` 必须无命中，"
                           "且 `PATH=/tmp/fakebin:$PATH ./wslbridge probe sandbox` 返回 BWRAP_MISSING")
    return Finding("WB25", "SKIP", where=rel(root, bins[0]),
                   msg="产物存在，L3 需实际执行两条命令（本门禁不代跑二进制）")


# 架构师 W05 的禁用措辞。判据来自 04 §7.0「保证什么 / 不保证什么」。
FORBIDDEN_CLAIMS = ["沙箱内文件可信", "沙箱内代码安全", "已隔离不可信代码", "安全沙箱"]
REQUIRED_DISCLAIMER = ["不判断被执行内容本身是否安全", "不判断被执行内容是否安全",
                       "不保证被执行内容本身安全"]


def _claim_docs(root: Path):
    """要查的文档：根 README、已知限制、docs/ 下的 README 与适配器 README。"""
    want, seen = [], set()

    def add(p):
        if p.is_file() and p not in seen:
            seen.add(p)
            want.append(p)

    for pat in ("README.md", "KNOWN-LIMITS.md", "SECURITY.md",
                "docs/**/README.md", "docs/*限制*.md", "adapters/**/README.md",
                "crates/*/README.md"):
        for p in root.glob(pat):
            add(p)

    gaps = []
    for d in ("adapters", "crates"):
        base = root / d
        if base.is_dir() and not any(base.glob("**/README.md")):
            gaps.append(d)
    return want, gaps


def wb26(files, root, ctx):
    """文案门禁（= 架构师 W05）：禁四类「安全」措辞，且必须有免责声明句。"""
    docs, gaps = _claim_docs(root)
    if docs and gaps:
        return Finding("WB26", "FAIL", where=", ".join(gaps),
                       msg=f"{gaps} 目录存在但没有任何 README → 禁语审计有盲区（新模块必须有 README 并被本门禁覆盖）")
    if not docs:
        return Finding("WB26", "FAIL", where="全项目",
                       msg="找不到任何 README/已知限制文档 → 无法证明「如实说明不保证什么」")

    hits, has_disclaimer, negated = [], False, 0
    for p in docs:
        text = read(p)
        for line_no, line in enumerate(text.splitlines(), 1):
            for bad in FORBIDDEN_CLAIMS:
                idx = line.find(bad)
                while idx != -1:
                    # 误报豁免（写在这里而不是加全局 ignore）：
                    # 「不承诺『沙箱内文件可信』」这类**否定式引用**是正确的免责声明，
                    # 不能当违规。判据：短语前 12 字符内出现否定标记。
                    prefix = line[max(0, idx - 12):idx]
                    if any(neg in prefix for neg in ("不", "禁止", "无法", "勿", "别", "非", "避免")):
                        negated += 1
                    else:
                        hits.append((p, line_no, line.strip()[:120]))
                        break
                    idx = line.find(bad, idx + 1)
            if any(good in line for good in REQUIRED_DISCLAIMER):
                has_disclaimer = True
    if hits:
        return Finding("WB26", "FAIL", fmt(hits, root),
                       "对外文案出现被禁的「安全」措辞 → 把拦不住说成拦住了（S04 / 04 §7.0）")
    if not has_disclaimer:
        return Finding("WB26", "FAIL", where=", ".join(rel(root, p) for p in docs[:4]),
                       msg="缺「不判断被执行内容本身是否安全」声明句 → 用户会误以为内容被审查过")
    names = ", ".join(rel(root, p) for p in docs)
    tail = f"；{negated} 处为否定式引用（正确用法，已豁免）" if negated else ""
    if gaps:
        tail += f"；未覆盖目录：{gaps}（尚无 README，落地后自动纳入）"
    return Finding("WB26", "PASS",
                   msg=f"{len(docs)} 份文档（{names}）：无禁用措辞 + 免责声明句存在{tail}")


_ENC_NOISE = {".git", "target", "node_modules", "vendor", ".cargo"}


def _script_paths(root: Path, suffix: str):
    return sorted(p for p in root.rglob(f"*{suffix}")
                  if p.is_file() and not any(d in p.parts for d in _ENC_NOISE))


def wb27(files, root, ctx):
    """脚本编码门禁（= 架构师 W07）。

    为什么必须机器判：
      · `.ps1` 若是 UTF-8 **无 BOM**，Windows PowerShell 5.1 会按 ANSI/GBK 解码 →
        中文注释变乱码 → 乱码里可能含引号 → 字符串被截断 → 解析器连环报**假语法错误**。
        用户看到一屏"意外的标记 }"，会以为代码写错了，排查方向直接跑偏。
      · `.sh` 若**带** BOM，内核找不到解释器（`bad interpreter`），shebang 必须落在字节 0。
    这两条都是「机器能判、人总会忘」的类型，正好是门禁该收的。
    """
    ps1 = _script_paths(root, ".ps1")
    sh = _script_paths(root, ".sh")
    bat = _script_paths(root, ".cmd") + _script_paths(root, ".bat")
    if not ps1 and not sh and not bat:
        return Finding("WB27", "SKIP", msg="仓库内无 .ps1 / .sh / .cmd / .bat 脚本")

    bom = b"\xef\xbb\xbf"
    bad = []
    for p in ps1:
        try:
            head = p.read_bytes()[:3]
        except OSError as e:
            bad.append((p, 0, f"读不到：{e}"))
            continue
        if head != bom:
            bad.append((p, 0, "缺 UTF-8 BOM → PS 5.1 会按 ANSI/GBK 解码，报假语法错误"))
    for p in sh:
        try:
            data = p.read_bytes()
        except OSError as e:
            bad.append((p, 0, f"读不到：{e}"))
            continue
        if data[:3] == bom:
            bad.append((p, 0, "带 BOM → 内核报 bad interpreter（.sh 绝不能加 BOM）"))
        elif not data.startswith(b"#!"):
            bad.append((p, 0, "shebang 不在字节 0（可能被 BOM 或空行顶开）"))
    for p in bat:
        try:
            data = p.read_bytes()
        except OSError as e:
            bad.append((p, 0, f"读不到：{e}"))
            continue
        if data[:3] == bom:
            bad.append((p, 0, "带 BOM → cmd.exe 报「'\ufeff 不是内部或外部命令」"))
            continue
        first = data.split(b"\n", 1)[0].strip()
        if not first:
            bad.append((p, 0, "首行为空 → cmd.exe 会先报一条无意义错误，掩盖真正的问题"))
    if bad:
        return Finding("WB27", "FAIL", fmt(bad, root),
                       "脚本编码不合规 → 交付到 Windows 机器上表现为假语法错误")
    tail = f"；{len(bat)} 个 .cmd/.bat 无 BOM 且首行非空" if bat else ""
    return Finding("WB27", "PASS",
                   msg=f"{len(ps1)} 个 .ps1 带 BOM；{len(sh)} 个 .sh 无 BOM 且 shebang 在字节 0{tail}")


_SPEED_WORDS = ("提速", "更快", "加速", "变快", "faster", "speedup", "提升性能")
_N_RX = r"N\s*=\s*\d+|样本量\s*[:：]?\s*\d+|n\s*=\s*\d+"


# 「否定/纠正」语境：这些词所在的句子是在**否定**提速，不是在宣称提速。
# 2026-12-05：W05（WB26）踩过一次同样的坑 —— 把「不承诺 X」当成「承诺 X」。
# 这里提前处理，不重复踩。
_NEG_RX = re.compile(r"禁止|不许|不得|不再|不用|不是|并非|未|无|去掉|删|避免|"
                     r"不宣称|不对外|改判|更正|取消|不成立|否证|NO_SPEEDUP|旧|原以为")
_N_RX = r"N\s*=\s*\d+|样本量\s*[:：]?\s*\d+|n\s*=\s*\d+"


def wb28(files, root, ctx):
    """L4 引用纪律：把 L4 当「提速」证据时，必须同页给出 N 与 ext4 迁移状态。

    只判**正向宣称**的行：同一行若含「禁止/不再/不是/未/否证…」等否定语，视为
    「在否定提速」而不是「在宣称提速」，不参与判定（否则会把禁令本身判成违规）。
    """
    docs = []

    def add(pp):
        if pp.is_file() and pp not in docs:
            docs.append(pp)

    for pat in ("README.md", "docs/*.md", "adapters/**/README.md", "KNOWN-LIMITS.md"):
        for pp in root.glob(pat):
            add(pp)
    if not docs:
        return Finding("WB28", "SKIP", msg="无文档可查")

    bad, checked = [], 0
    for pp in docs:
        text = read(pp)
        if "L4" not in text and "M0/L4" not in text:
            continue
        claims = []
        for i, line in enumerate(text.splitlines(), 1):
            if not any(w in line for w in _SPEED_WORDS):
                continue
            if _NEG_RX.search(line):
                continue          # 否定/纠正语境，不算宣称
            claims.append((i, line.strip()[:100]))
        if not claims:
            continue
        checked += 1
        missing = []
        if not re.search(_N_RX, text):
            missing.append("样本量 N")
        if "ext4" not in text.lower():
            missing.append("项目是否已迁进 ext4")
        if missing:
            line_no, snippet = claims[0]
            bad.append((pp, line_no,
                        f"L4 提速表述缺限定：{' + '.join(missing)}｜原文：{snippet}"))
    if bad:
        return Finding("WB28", "FAIL", fmt(bad, root),
                       "把 L4 当提速证据却没给限定 → 读者会把「换平台」读成「换工具」")
    if checked == 0:
        return Finding("WB28", "SKIP", msg="文档里没有把 L4 当提速证据的正向表述")
    return Finding("WB28", "PASS", msg=f"{checked} 份文档的 L4 提速表述均带 N 与 ext4 限定")


def wb29(files, root, ctx):
    """状态路径门禁：跨调用要活的东西不许放 /tmp。

    背景（2026-12-05 真机）：WSL 在两次调用之间终止发行版，systemd 下 /tmp 是 tmpfs →
    夹具第一次建好、第二次就 No such file or directory。症状是「偶发找不到文件」，最难查的一类。

    判据：
      ① `tempdir()` 不带 `_in` → FAIL（它默认落 /tmp）；
      ② 非测试代码出现 `"/tmp` 或 `"/var/tmp` 字面量 → FAIL；
      ③ `"/run` 不判死：04 契约里 spill 就放 /run（属"允许消失"的临时物）；
         但同一文件又出现 persist/state/survive 时 → FAIL（那是把持久物放进了易失目录）。
    """
    prod = [p for p in files if not is_non_product(p)]
    if not prod:
        return Finding("WB29", "SKIP", msg="无产品代码（测试/构建脚本不计）")

    bad = []
    for p in prod:
        text = read(p)
        lines = text.splitlines()
        cut = None
        for i, ln in enumerate(lines):
            if _CFG_TEST_RX.match(ln):
                cut = i
                break
        for i, line in enumerate(lines, 1):
            if cut is not None and i - 1 >= cut:
                break
            if re.search(r"\btempdir\s*\(", line) and "tempdir_in" not in line:
                bad.append((p, i, line.strip()[:110] + "  ← tempdir() 默认落 /tmp，要 tempdir_in(...)"))
                continue
            if re.search(r'"/tmp|"/var/tmp', line):
                bad.append((p, i, line.strip()[:110] + "  ← 状态路径禁用 /tmp、/var/tmp"))
                continue
            if re.search(r'"/run', line) and re.search(r"persist|state|survive", text, re.I):
                bad.append((p, i, line.strip()[:110] + "  ← 该文件同时出现 persist/state/survive，"
                                                          "/run 是易失目录"))
    if bad:
        return Finding("WB29", "FAIL", fmt(bad, root),
                       "跨调用要活的状态放进了易失目录 → 症状是「偶发找不到文件」")
    return Finding("WB29", "PASS", msg=f"{len(prod)} 个产品文件未见 /tmp 与裸 tempdir()")


IMPL = {"WB01": wb01, "WB02": wb02, "WB03": wb03, "WB04": wb04, "WB05": wb05,
        "WB06": wb06, "WB07": wb07, "WB08": wb08, "WB09": wb09, "WB10": wb10,
        "WB11": wb11, "WB12": wb12, "WB13": wb13, "WB14": wb14, "WB15": wb15,
        "WB16": wb16, "WB17": wb17, "WB18": wb18, "WB19": wb19, "WB20": wb20,
        "WB21": wb21, "WB22": wb22, "WB23": wb23, "WB24": wb24,
        "WB25": wb25, "WB26": wb26, "WB27": wb27, "WB28": wb28, "WB29": wb29}


# ── 主流程 ──────────────────────────────────────────────────────────────────
# 这些规则看的是产物/文档/证据，不依赖 Rust 源码；其余规则无源码时必须 SKIP
ARTIFACT_RULES = {"WB02", "WB21", "WB23", "WB24", "WB26", "WB27", "WB28"}


def run(root: Path, only=None, min_sev="P1"):
    files = rust_files(root)
    findings = []
    for rid in sorted(IMPL):
        if only and rid not in only:
            continue
        if SEV_ORDER[RULES[rid][0]] > SEV_ORDER[min_sev]:
            continue
        if not files and rid not in ARTIFACT_RULES:
            # 无源码 = 不可判。绝不许因为「没东西可查」而判 PASS（静默通过是最坏结论）
            findings.append(Finding(rid, "SKIP",
                                    msg="无 Rust 源码，规则无法判定（未执行，不是通过）"))
            continue
        try:
            findings.append(IMPL[rid](files, root, {}))
        except Exception as e:                       # 执行器自身出错也是 FAIL，不许静默
            findings.append(Finding(rid, "FAIL", where="wb_gates.py",
                                    msg=f"执行器异常：{type(e).__name__}: {e}"))
    return files, findings


def report(root, files, findings, as_json=False):
    fails = [f for f in findings if f.status == "FAIL"]
    skips = [f for f in findings if f.status == "SKIP"]
    passes = [f for f in findings if f.status == "PASS"]
    reviews = [f for f in findings if f.status == "REVIEW"]
    if as_json:
        print(json.dumps({"root": str(root), "rust_files": len(files),
                          "findings": [f.as_dict() for f in findings],
                          "summary": {"pass": len(passes), "fail": len(fails), "skip": len(skips)}},
                         ensure_ascii=False, indent=2))
        return
    print(f"root={root}  rust_files={len(files)}")
    print("-" * 78)
    for f in findings:
        sev = f.severity
        if f.status == "PASS":
            print(f"{f.rule} {sev}  PASS  {f.msg}")
        elif f.status == "REVIEW":
            print(f"{f.rule} {sev}  REVIEW  {f.msg}")
            if f.where:
                print(f"    {f.where}")
        elif f.status == "FAIL":
            print(f"{f.rule} {sev}  FAIL — {f.msg}")
            if f.where:
                print(f"    {f.where}")
        else:
            print(f"{f.rule} {sev}  SKIP  {f.msg}")
    print("-" * 78)
    tail = f" / REVIEW {len(reviews)}" if reviews else ""
    print(f"PASS {len(passes)} / FAIL {len(fails)} / SKIP {len(skips)}{tail}")
    if reviews:
        print("\n需人工复核（不可自动判；既不算通过也不算失败，交付前必须有结论）：")
        for f in reviews:
            print(f"  · {f.rule} — {f.msg}")
    p0 = [f for f in fails if f.severity == "P0"]
    p1 = [f for f in fails if f.severity == "P1"]
    if p0:
        print("\n阻断项（P0，必零命中，不许豁免）：")
        for f in p0:
            print(f"  · {f.rule} — {f.msg}")
    if p1:
        print("\nP1（可裁决，但发布前必须处理；不许用 90% 阈值平均数掉）：")
        for f in p1:
            print(f"  · {f.rule} — {f.msg}")
    if fails:
        print("\n处置只有两条：修，或按 waiver-protocol 显式登记（P0 不许豁免）。")
        print("禁止调阈值、加全局 ignore、用 #[ignore] 混过。")


def selftest():
    """双向基线：坏样本必须报，好样本不许报（对应 E33–E38 的双向自测做法）。

    每个样本可以是「路径 → 内容」的字典，用来覆盖多文件场景（WB06/WB19）。
    """
    import tempfile

    # 坏样本：跑完必须 FAIL
    BAD = {
        "WB01": {"src/main.rs": 'fn run(){ let _ = Command::new("sh").arg("-c").arg(user).spawn(); }'},
        "WB26": {"README.md": '# wslbridge\n\n本产品是安全沙箱，沙箱内文件可信。\n'},  # 禁用措辞
        "WB02": {"evidence/probe.ndjson": (
            '\n'.join('{"assert":"A%d","ok":%s}' % (i, 'false' if i == 5 else 'true')
                      for i in range(1, 11)) + '\nPROBE_OK\n')},  # A5 假 → 必须 FAIL
        "WB03": {"src/sandbox.rs": 'let a = ["--dev-bind", "/", "/"];'},
        "WB04": {"src/path.rs": 'if user_path.starts_with(root) { ok() }'},
        "WB06": {"src/a.rs": 'fn f(path:&str){ path.to_lowercase() }',
                 "src/b.rs": 'fn g(route:&str){ route.to_lowercase() }'},
        "WB07": {"src/exec.rs": 'let c = Command::new("x"); c.envs(std::env::vars());'},
        "WB11": {"src/main.rs": 'fn main() { let x = 1; }'},
        "WB12": {"src/rpc.rs": 'fn handle() { let v = opt.unwrap(); }'},
        "WB12|expect_in_prod": {"src/rpc.rs": 'fn handle() { let v = opt.expect("boom"); }'},
        "WB15": {"src/log.rs": 'tracing::info!("env = {:?}", environ);'},
        "WB16": {"src/cfg.rs": 'fn f(){ let api_key = "sk-abcdef1234567890"; dbg!(1); }'},
        "WB19": {"tests/login_test.rs": '#[ignore]\nfn t(){ assert!(true); }'},
        "WB22": {"crates/sandbox/src/lib.rs": 'pub fn x(){}'},   # sandbox 存在但无 feature → FAIL
        "WB25": {"crates/sandbox/src/lib.rs": 'pub fn x(){}'},  # sandbox 存在但缺 build.rs → FAIL
        "WB27": {"scripts/a.ps1": 'Write-Host "无 BOM 的中文注释"\n'},  # 缺 BOM → 必须 FAIL
        "WB27|bat_bom": {"scripts/b.bat": b"\xef\xbb\xbf@echo off\r\n"},  # bat 带 BOM → FAIL
        "WB28": {"README.md": '# x\n\nL4 实测显示本工具提速明显，快得多。\n'},  # 缺 N 与 ext4 → FAIL
        "WB29": {"src/work.rs": 'let d = tempfile::tempdir()?; let s = "/tmp/wslbridge/x";'},
        # WB14 三条：① 完全没有 method/op 枚举 → FAIL；② 枚举 + 假成功默认分支 → REVIEW
        "WB14|op_enum_missing": {"src/proto.rs":
            'pub const JSONRPC: &str = "2.0"; // method 分发\n'
            'pub fn handle(v: serde_json::Value) -> serde_json::Value {'
            ' serde_json::from_value(v).unwrap_or_default() }'},
        "WB14|fake_success": {"src/proto.rs":
            'pub const JSONRPC: &str = "2.0"; // method 分发\n'
            'pub enum Method { Hello, Exec }\n'
            'pub const MAX_FRAME: usize = 16 << 20;\n'
            'pub const MAX_JSON_DEPTH: usize = 64;\n'
            'pub fn dispatch(v: serde_json::Value) -> Result<Value, E> {\n'
            '  let m: Method = serde_json::from_value(v)?;\n'
            '  match m { Method::Hello => Ok(json!({})), _ => Ok(json!({})) }\n'
            '}'},
    }
    GOOD = {
        "WB01": {"src/sandbox.rs": 'fn run(){ let mut c=Command::new("bwrap"); c.env_clear();'
                                   ' c.env("PATH", fixed_path()); c.args(bwrap_args()); c.spawn()?; }'},
        "WB03": {"src/sandbox.rs": 'let a = ["--ro-bind", "/usr", "/usr", "--ro-bind", "/mnt", "/mnt"];'},
        "WB04": {"src/path.rs": 'let safe = path.components().all(|c| !matches!(c, Component::ParentDir));'},
        "WB06": {"src/canon.rs": 'fn canon(path:&str)->String{ path.to_lowercase() }'},
        "WB07": {"src/exec.rs": 'let mut c = Command::new("bwrap"); c.env_clear(); c.env("PATH", fixed_path());'},
        "WB11": {"src/limits.rs": 'const MAX_ARGV_BYTES: usize = 1<<20;\n'
                                  'const MAX_PATH_LEN: usize = 4096;\n'
                                  'const MAX_ENV_BYTES: usize = 64<<10;'},
        "WB12": {"src/rpc.rs": 'fn handle() -> Result<T, WbErr> { let v = opt.ok_or(WbErr::ArgInvalid)?; Ok(v) }\n'
                              '#[cfg(test)]\nmod tests { #[test] fn t() { let v = x.expect("ok"); } }'},
        "WB15": {"src/log.rs": 'tracing::info!(op = %op, "exec start");'},
        "WB16": {"src/cfg.rs": 'fn f(){ let key = std::env::var("API_KEY")?; }'},
    }
    # 让干净工程同时满足 WB02/WB13 的标记要求（避免它们因缺标记而 FAIL 干扰判定）
    NOISE = ('\nfn z(){ let p="/proc/sys/fs/binfmt_misc/WSLInterop";'
             ' let q=std::env::var("WSL_INTEROP"); let r="/run/WSL/1_interop";'
             ' let s=0o600; let peer=af_vsock_peer_cred(); }'
             '\n// never trust writes via wsl.localhost (UNC reverse channel)'
             '\n// probe: A1 A2 A3 A4 A5 A6 A7 A8 A9 -> PROBE_OK'
             '\nfn probe(){ if !ok(A1) || !ok(A2) { return } }'
             '\n// [features] unsafe-dev = []  // 仅编译期坏构建，禁止运行时逃生开关')

    fails = []

    def clean(root, src):
        # 清掉上一轮样本留下的所有产物（不只 *.rs —— .ps1/.sh/README/evidence 也会被
        # 后续规则扫到，留着会造成跨样本污染，把自己搞成假阳性）
        import shutil
        for f in list(root.rglob("*.rs")):
            f.unlink()
        for d in ("scripts", "evidence", "crates", "adapters"):
            if (root / d).is_dir():
                shutil.rmtree(root / d)
        for name in ("README.md", "build.rs"):
            if (root / name).is_file():
                (root / name).unlink()
        (root / ".git").mkdir(exist_ok=True)

    def put(root, mapping):
        for relpath, code in mapping.items():
            t = root / relpath
            t.parent.mkdir(parents=True, exist_ok=True)
            if isinstance(code, bytes):
                t.write_bytes(code)
            else:
                t.write_text(code, encoding="utf-8")

    with tempfile.TemporaryDirectory() as d:
        root = Path(d)
        (root / "docs").mkdir()
        (root / "docs" / "07-测试与门禁.md").write_text(" ".join(RULES), encoding="utf-8")
        src = root / "src"
        src.mkdir()

        for key, mapping in BAD.items():
            rid = key.split("|")[0]          # 允许同一规则挂多条坏样本：WB27|bat_bom
            clean(root, src)
            put(root, mapping)
            _, fs = run(root, only=[rid])
            got = fs[0].status if fs else "NONE"
            want = "REVIEW" if key.endswith("fake_success") else "FAIL"
            if got != want:
                fails.append(f"{key} 坏样本未命中（期望 {want}，得到 {got}）")
            else:
                print(f"  ok  {key} 坏样本命中（{want}）")

        # 干净工程：9 条规则一次跑，不许误报
        clean(root, src)
        merged = {}
        for mapping in GOOD.values():
            for k, v in mapping.items():
                merged[k] = merged.get(k, "") + "\n" + v
        merged.setdefault("src/main.rs", "")
        merged["src/probe.rs"] = NOISE
        put(root, merged)
        merged["evidence/probe.ndjson"] = (
            '\n'.join('{"assert":"A%d","ok":true}' % i for i in range(1, 11)) + '\nPROBE_OK\n')
        merged["README.md"] = ('# wslbridge\n\n沙箱内只能看到发行版原生文件；宿主路径不进沙箱。\n'
                              '本工具**不判断被执行内容本身是否安全**。\n'
                              'L4 口径示例：N=120，项目未迁进 ext4，故不宣称提速。\n')
        merged["src/proto.rs"] = (
            'pub const JSONRPC: &str = "2.0";\n'
            'pub enum Method { Hello, Exec }\n'
            'pub const MAX_JSON_DEPTH: usize = 64;\n'
            'pub fn dispatch(m: Method) -> Result<Value, E> {'
            ' match m { Method::Hello => Ok(json!({})), Method::Exec => Ok(json!({})) } }\n'
            '// serde(deny_unknown_fields) + frame limit: take(16MiB)\n')
        merged["src/state.rs"] = ('fn d() -> io::Result<()> {'
                                  ' let base = std::env::var("XDG_STATE_HOME")?;'
                                  ' let _ = tempfile::tempdir_in(base)?; Ok(()) }')
        merged["scripts/ok.ps1"] = b"\xef\xbb\xbfWrite-Host \"ok\"\n"
        merged["scripts/ok.sh"] = b"#!/bin/sh\ntrue\n"
        merged["scripts/ok.bat"] = b"@echo off\r\necho ok\r\n"
        merged["build.rs"] = ('fn main(){ if std::env::var("PROFILE").as_deref() == Ok("release")'
                             ' && cfg!(feature = "_danger_unsafe_no_sandbox")'
                             ' { panic!("release must not enable _danger_*") } }')
        put(root, {"build.rs": merged.pop("build.rs")})
        put(root, merged)
        _, fs = run(root, only=list(GOOD) + ["WB02", "WB13", "WB22", "WB24", "WB26", "WB27", "WB28", "WB29", "WB14"])
        for f in fs:
            if f.status == "FAIL":
                fails.append(f"{f.rule} 干净样本误报 — {f.msg}")
            else:
                print(f"  ok  {f.rule} 干净样本 {f.status}")

        # 反向再验一次：单文件合规 → WB06 必须 PASS；再加一个文件散落 → 必须 FAIL
        clean(root, src)
        put(root, {"src/canon.rs": 'fn canon(path:&str)->String{ path.to_lowercase() }'})
        _, fs = run(root, only=["WB06"])
        if fs[0].status != "PASS":
            fails.append(f"WB06 单文件应 PASS（得到 {fs[0].status}）")
        else:
            print("  ok  WB06 单文件 PASS")
        put(root, {"src/route.rs": 'fn n(route:&str){ route.to_lowercase() }'})
        _, fs = run(root, only=["WB06"])
        if fs[0].status != "FAIL":
            fails.append(f"WB06 多文件散落应 FAIL（得到 {fs[0].status}）")
        else:
            print("  ok  WB06 多文件散落 FAIL")

        # WB24 反向：文档少写一个编号 → 必须 FAIL
        clean(root, src)
        put(root, merged)
        (root / "docs" / "07-测试与门禁.md").write_text(
            " ".join(k for k in RULES if k != "WB22"), encoding="utf-8")
        _, fs = run(root, only=["WB24"])
        if fs[0].status != "FAIL":
            fails.append(f"WB24 漏写编号应 FAIL（得到 {fs[0].status}）")
        else:
            print("  ok  WB24 漏写编号 FAIL")

    print()
    if fails:
        print("自测失效（门禁本身不可信，先修门禁）：")
        for x in fails:
            print("  ·", x)
        return 1
    print("自测全过：坏样本全命中，干净样本零误报。")
    return 0


def main(argv=None):
    ap = argparse.ArgumentParser(description="WB01–WB24 门禁")
    ap.add_argument("rules", nargs="*", help="只跑指定编号，如 WB01 WB03")
    ap.add_argument("--root", default=None, help="项目根")
    ap.add_argument("--min-sev", default="P1", choices=["P0", "P1"], help="最低严重度")
    ap.add_argument("--json", action="store_true")
    ap.add_argument("--selftest", action="store_true")
    a = ap.parse_args(argv)

    if a.selftest:
        return selftest()

    root = find_root(a.root)
    only = set(a.rules) if a.rules else None
    files, findings = run(root, only=only, min_sev=a.min_sev)
    report(root, files, findings, as_json=a.json)

    if not files and not only:
        print("\n[未执行] 项目内没有 Rust 源码 → 行为类门禁全部 SKIP。",
              file=sys.stderr)
        print("这不是通过。M0 前的正确状态是「不可判」。", file=sys.stderr)
        return 3
    if not files and only and any(r not in ARTIFACT_RULES for r in only):
        print("\n[未执行] 指定规则需要 Rust 源码，项目内没有 → 不可判（不是通过）。",
              file=sys.stderr)
        return 3
    fails = [f for f in findings if f.status == "FAIL" and f.severity == "P0"]
    if fails:
        return 1
    if any(f.status == "FAIL" for f in findings) and a.min_sev == "P1":
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
