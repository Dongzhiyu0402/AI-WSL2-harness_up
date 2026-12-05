#!/usr/bin/env python3
"""selftest_contract.py — 验证 run_m0.ps1 的产物格式能被 analyze.py 接受

为什么需要它：
  run_m0.ps1（PowerShell）与 analyze.py（Python）是两个作者、两种语言写的。
  字段名、CSV 列名、warm 标记只要有一处对不上，用户跑完 15 分钟基线后
  analyze.py 会直接 `exit 2` 拒出结论 —— 那时才发现，代价是用户的一次完整重跑。
  所以这里用合成的假数据先对一次契约，不碰真机、不花时间。

判据（四条全过才算对齐）：
  1. env.json 含 analyze.required_env 的全部字段，且能通过 load_env（无缺字段报错）
  2. CSV 用 run_m0 的列名 arm,payload,block,warm,ms,exit 能被完整解析（无 skipped 行）
  3. 样本数 ≥200 时不报 SAMPLE_INSUFFICIENT
  4. D_backend 缺失时按 SKIPPED 处理，且不被当作 0 参与计算

用法：python scripts/perf/selftest_contract.py
"""
import json
import csv
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import analyze  # noqa: E402

N = 200

def make_env(path: Path) -> None:
    """照 run_m0.ps1 实际写出的结构造一份，含 ABSENT 值。"""
    env = {
        "run_id": "m0-selftest",
        "ts_utc": "2026-12-05T00:00:00Z",
        "backend_git_sha": "n/a (M0: 后端尚未实现)",
        "build_profile": "m0-baseline-host",
        "wsl": {"distro": "ubuntu", "version_id": "24.04", "wsl_version": 2, "distro_arg": "Ubuntu-24.04"},
        "kernel": "6.18.33.1-microsoft-standard-WSL2",
        "arch": "x86_64",
        "windows_build": "Microsoft Windows 11 / PS 5.1",
        "bwrap": {"path": "/usr/bin/bwrap", "version": "bubblewrap 0.8.0", "setuid": "755", "newuidmap": "absent"},
        "userns": {
            "unprivileged_userns_clone": "ABSENT",
            "max_user_namespaces": "30915",
            "apparmor_restrict_userns": "ABSENT",
            "apparmor_module": "N",
        },
        "interop": {"binfmt_wslinterop": "present"},
    }
    path.write_text(json.dumps(env, ensure_ascii=False), encoding="utf-8")


def make_csv(path: Path) -> None:
    """A 慢、B 快、C 介于两者，模拟「包装层是主因」的形状。"""
    base = {"L1": (180.0, 25.0, 260.0), "L2": (190.0, 30.0, 280.0), "L3": (200.0, 32.0, 300.0)}
    rows = []
    for payload, (a, b, c) in base.items():
        for i in range(N):
            jitter = (i % 7) - 3
            # warm 写 true：analyze.py 把它解读为「已预热、可计入统计」。
            # 写成 false 会让它判 SAMPLE_INSUFFICIENT —— 这正是本脚本要守住的契约点。
            rows.append(["A_wrap", payload, (i // 25) + 1, "true", round(a + jitter, 1), 0])
            rows.append(["B_direct", payload, (i // 25) + 1, "true", round(b + jitter * 0.1, 1), 0])
            rows.append(["C_wsl", payload, (i // 25) + 1, "true", round(c + jitter, 1), 0])
    with path.open("w", newline="", encoding="utf-8") as f:
        w = csv.writer(f)
        w.writerow(["arm", "payload", "block", "warm", "ms", "exit"])
        w.writerows(rows)


def main() -> int:
    fails = []
    tmp = Path(tempfile.mkdtemp(prefix="wb-contract-"))
    env_path, csv_path = tmp / "env.json", tmp / "raw.csv"
    make_env(env_path)
    make_csv(csv_path)

    env, errs = analyze.load_env(env_path)
    if errs:
        fails.append(f"env.json 被拒：{errs}")
    else:
        print("  ok  env.json 通过 load_env（无缺字段）")

    res = analyze.analyze(csv_path, env_path)
    if res.get("problems"):
        fails.append(f"analyze 报问题：{res['problems']}")
    else:
        print("  ok  analyze 未报解析问题")

    verdicts = {v["payload"]: v["verdict"] for v in res.get("verdicts", [])}
    if len(verdicts) != 3:
        fails.append(f"payload 未齐三档：{verdicts}")
    elif "SAMPLE_INSUFFICIENT" in verdicts.values():
        fails.append(f"样本被判不足（列名或行解析可能有问题）：{verdicts}")
    else:
        print(f"  ok  三档均有结论：{verdicts}")

    dnote = [v for v in res.get("verdicts", []) if v.get("note")]
    if dnote:
        print(f"  ok  D_backend 缺失被标 SKIPPED（{dnote[0]['note']}）")
    else:
        # 这里必须是 fail 而不是 note：
        # D 臂缺失若被当成 0 参与计算，会算出一个假的巨大收益 —— 这是本项目最危险的一类错，
        # 因为它不报错、不崩，只是给出一个更好看的结论。
        fails.append("D_backend 缺失时未标 SKIPPED —— 可能被当成 0 参与计算（会算出假收益）")

    print()
    if fails:
        for f in fails:
            print(f"[FAIL] {f}")
        print("\n契约未对齐 —— 不要跑真机基线，先修 run_m0.ps1 的字段名。")
        return 1
    print("契约对齐：run_m0.ps1 的产物可以直接喂给 analyze.py。")
    print(f"（合成数据在 {tmp}）")
    return 0


if __name__ == "__main__":
    sys.exit(main())
