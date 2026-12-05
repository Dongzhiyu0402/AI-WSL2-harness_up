#!/usr/bin/env python3
"""M0 性能基线分析器（纯标准库）。

`docs/07-测试与门禁.md` §6.8 规定：性能结论必须能由「env.json + raw.jsonl + analyze.py」
三者复现，缺一不许出结论。本文件是其中的 analyze.py。

输入 raw.jsonl，每行一条样本：
    {"ts":"2026-12-05T03:15:00.123Z","block":1,"path":"A","payload":"L2",
     "warm":true,"ms":412.7,"exit":0,"stdout_len":3,"stderr_len":0}

路径定义（§6.1）：
    A = Windows 原生 Harness 经 pwsh -NoLogo -NoProfile 包装
    B = Windows 原生直连 CreateProcess（理论下界）
    C = 本后端（WSL2 + bwrap）

三量（§6.7）：
    Δ_wrap  = p50(A) − p50(B)    包装固定开销
    Δ_net   = p50(B) − p50(C)    本后端净收益（负 = 更慢）
    Δ_total = p50(A) − p50(C)    用户可感知总改善

用法:
    python3 scripts/perf/analyze.py --raw raw.jsonl --env env.json
    python3 scripts/perf/analyze.py --raw raw.jsonl --env env.json --json
    python3 scripts/perf/analyze.py --selftest

退出码:
    0 出结论（判据已判）
    2 样本不足 / 缺 env.json / 格式错 → **拒绝出结论**（这是本脚本最重要的行为）
    1 自测失效
"""
from __future__ import annotations

import argparse
import json
import math
import statistics
import sys
from pathlib import Path

# ── 判据阈值（§6.7）。性质：本文件提出的判据参数，不是测量结果。
#    改这些值必须由用户重新拍板并写入 DECISIONS.md —— 测试侧不得单方面调整。
THR = {
    "n_min": 200,            # 每（路径×载荷×warm）最低有效样本
    "wrap_ratio": 0.60,      # Δ_wrap 占 Δ_total 的最低比例
    "wrap_p50": 1500.0,      # Δ_wrap p50 下限 ms
    "wrap_p95": 2000.0,      # Δ_wrap p95 下限 ms
    "net_min": 300.0,        # Δ_net p50 下限 ms
    "p99_ratio_max": 1.20,   # p99(C) ≤ 1.20 × p99(B)
    "fail_rate_max": 0.005,  # C 的失败率上限
    "noise": 0.05,           # 同路径两 block p50 相对差 ≤5% 视为噪声
}
PATHS = ("A", "B", "C")
PAYLOADS = ("L1", "L2", "L3")


# ── 统计 ────────────────────────────────────────────────────────────────────
def percentile(sorted_vals, q):
    """线性插值分位数（与 numpy 默认一致）。要求 sorted_vals 已升序且非空。"""
    if not sorted_vals:
        return float("nan")
    if len(sorted_vals) == 1:
        return float(sorted_vals[0])
    pos = q * (len(sorted_vals) - 1)
    lo = int(math.floor(pos))
    hi = int(math.ceil(pos))
    if lo == hi:
        return float(sorted_vals[lo])
    frac = pos - lo
    return float(sorted_vals[lo] * (1 - frac) + sorted_vals[hi] * frac)


def describe(vals):
    v = sorted(vals)
    if not v:
        return {"n": 0}
    q1 = percentile(v, 0.25)
    q3 = percentile(v, 0.75)
    return {
        "n": len(v),
        "p50": round(percentile(v, 0.50), 1),
        "p90": round(percentile(v, 0.90), 1),
        "p95": round(percentile(v, 0.95), 1),
        "p99": round(percentile(v, 0.99), 1),
        "max": round(v[-1], 1),
        "min": round(v[0], 1),
        "iqr": round(q3 - q1, 1),
        "std": round(statistics.pstdev(v), 1) if len(v) > 1 else 0.0,
    }


def group_key(r):
    return (r.get("path"), r.get("payload"), bool(r.get("warm", True)))


def load_raw(path: Path):
    rows, errors = [], []
    for i, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        line = line.strip()
        if not line:
            continue
        try:
            r = json.loads(line)
        except json.JSONDecodeError as e:
            errors.append(f"raw.jsonl:{i} 非法 JSON（{e}）")
            continue
        if r.get("path") not in PATHS:
            errors.append(f"raw.jsonl:{i} path 非法：{r.get('path')!r}")
            continue
        if r.get("payload") not in PAYLOADS:
            errors.append(f"raw.jsonl:{i} payload 非法：{r.get('payload')!r}")
            continue
        if not isinstance(r.get("ms"), (int, float)):
            errors.append(f"raw.jsonl:{i} ms 不是数字：{r.get('ms')!r}")
            continue
        rows.append(r)
    return rows, errors


def load_env(path: Path):
    """env.json 是「结论可复现」的前提。缺字段不算可复现（§9.3）。"""
    required = ["run_id", "ts_utc", "backend_git_sha", "build_profile",
                "wsl", "kernel", "arch", "windows_build", "bwrap", "userns"]
    try:
        env = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as e:
        return None, [f"env.json 不可读或非法：{e}"]
    miss = [k for k in required if k not in env]
    if miss:
        return env, [f"env.json 缺字段 {miss} → 环境未固定，结论不可复现"]
    return env, []


# ── 判定 ────────────────────────────────────────────────────────────────────
def judge(desc_by_key, fail_rates):
    """→ (结论列表, 总体结论)。结论 ∈ 判据1成立 / 判据2成立 / 不值得 / 样本不足 / 不成立"""
    out = []
    for payload in PAYLOADS:
        need = [(p, payload, True) for p in PATHS]
        if any(desc_by_key.get(k, {}).get("n", 0) < THR["n_min"] for k in need):
            got = {p: desc_by_key.get((p, payload, True), {}).get("n", 0) for p in PATHS}
            out.append({"payload": payload, "verdict": "SAMPLE_INSUFFICIENT",
                        "detail": f"样本不足（需每格 ≥{THR['n_min']}）：{got}"})
            continue

        a = desc_by_key[("A", payload, True)]
        b = desc_by_key[("B", payload, True)]
        c = desc_by_key[("C", payload, True)]
        d_wrap = a["p50"] - b["p50"]
        d_net = b["p50"] - c["p50"]
        d_total = a["p50"] - c["p50"]
        wrap_ratio = (d_wrap / d_total) if d_total else float("nan")
        fr = fail_rates.get(("C", payload, True), 0.0)

        j1 = (d_total != 0 and wrap_ratio >= THR["wrap_ratio"]
              and d_wrap >= THR["wrap_p50"] and a["p95"] - b["p95"] >= THR["wrap_p95"])
        j2 = (d_net >= THR["net_min"] and c["p99"] <= THR["p99_ratio_max"] * b["p99"]
              and fr <= THR["fail_rate_max"])
        j3 = d_net < 100.0 or abs(d_net) <= THR["noise"] * max(b["p50"], 1e-9) * 1e9

        if j1:
            v = "WRAP_IS_ROOT_CAUSE"          # 判据 1：主因是 pwsh 包装 → 按 D10 降级
        elif j2:
            v = "WSL2_WORTH_IT"               # 判据 2：值得上
        elif j3 or d_net < 100.0:
            v = "NOT_WORTH_IT"                # 判据 3：不值得
        else:
            v = "INCONCLUSIVE"                # 落在中间带 → 不许硬判
        out.append({
            "payload": payload, "verdict": v,
            "delta_wrap_ms": round(d_wrap, 1),
            "delta_net_ms": round(d_net, 1),
            "delta_total_ms": round(d_total, 1),
            "wrap_ratio": None if math.isnan(wrap_ratio) else round(wrap_ratio, 3),
            "p99_C_over_B": round(c["p99"] / b["p99"], 3) if b["p99"] else None,
            "fail_rate_C": round(fr, 5),
            "judge": {"1_wrap_root_cause": j1, "2_wsl2_worth_it": j2},
            "evidence": {"A": a, "B": b, "C": c},
        })
    prio = {"WRAP_IS_ROOT_CAUSE": 0, "WSL2_WORTH_IT": 1, "NOT_WORTH_IT": 2,
            "INCONCLUSIVE": 3, "SAMPLE_INSUFFICIENT": 4}
    worst = min(out, key=lambda x: prio[x["verdict"]])["verdict"] if out else "SAMPLE_INSUFFICIENT"
    return out, worst


def analyze(raw: Path, env: Path):
    problems = []
    env_data, env_err = load_env(env)
    problems += env_err
    rows, raw_err = load_raw(raw)
    problems += raw_err
    if not rows:
        problems.append("raw.jsonl 无有效样本")

    buckets, fails = {}, {}
    for r in rows:
        k = group_key(r)
        if r.get("exit", 0) == 0:
            buckets.setdefault(k, []).append(float(r["ms"]))
        else:
            fails[k] = fails.get(k, 0) + 1
    all_key = set(list(buckets) + list(fails))
    fail_rates = {k: fails.get(k, 0) / max(1, fails.get(k, 0) + len(buckets.get(k, [])))
                  for k in all_key}

    desc = {k: describe(v) for k, v in buckets.items()}
    verdicts, overall = judge(desc, fail_rates)

    # 噪声带自检（§6.7）：同路径同载荷同 warm 档，相邻 block p50 相对差 >5% → 该时段作废
    noise = []
    by_block = {}
    for r in rows:
        if r.get("exit", 0) != 0:
            continue
        by_block.setdefault((r["path"], r["payload"], bool(r.get("warm", True)),
                             r.get("block")), []).append(float(r["ms"]))
    blocks = {}
    for k, v in by_block.items():
        blocks.setdefault(k[:3], []).append((k[3], describe(v)["p50"]))
    for k, lst in blocks.items():
        lst.sort(key=lambda x: (x[0] is None, x[0]))
        for (b1, p1), (b2, p2) in zip(lst, lst[1:]):
            if p1 and abs(p2 - p1) / p1 > THR["noise"]:
                noise.append({"group": list(k), "blocks": [b1, b2],
                              "p50": [p1, p2],
                              "rel_diff": round(abs(p2 - p1) / p1, 3)})

    return {"env": env_data, "n_rows": len(rows), "n_valid": sum(len(v) for v in buckets.values()),
            "describe": {"|".join(map(str, k)): v for k, v in desc.items()},
            "fail_rates": {"|".join(map(str, k)): round(v, 5) for k, v in fail_rates.items()},
            "verdicts": verdicts, "overall": overall,
            "noise_blocks": noise, "problems": problems,
            "thresholds": THR}


def report(res, as_json=False):
    if as_json:
        print(json.dumps(res, ensure_ascii=False, indent=2))
        return
    if res["problems"]:
        print("拒绝出结论，先修以下问题：")
        for p in res["problems"]:
            print("  ·", p)
        print("\n（§9 证据规范：env.json 缺失或样本不足时，性能结论无效。不是「大概没问题」。）")
        return
    print(f"run_id={res['env'].get('run_id')}  样本 {res['n_valid']} 条（有效）")
    print(f"环境：{res['env'].get('distro', res['env'].get('wsl'))}  "
          f"kernel={res['env'].get('kernel')}  build={res['env'].get('windows_build')}")
    print("-" * 96)
    print(f"{'路径|载荷|warm':<22}{'n':>6}{'p50':>9}{'p90':>9}{'p95':>9}{'p99':>9}{'max':>9}")
    for k, v in sorted(res["describe"].items()):
        print(f"{k:<22}{v.get('n',0):>6}{v.get('p50',0):>9}{v.get('p90',0):>9}"
              f"{v.get('p95',0):>9}{v.get('p99',0):>9}{v.get('max',0):>9}")
    print("-" * 96)
    for v in res["verdicts"]:
        if v["verdict"] == "SAMPLE_INSUFFICIENT":
            print(f"[{v['payload']}] 样本不足 — {v['detail']}")
            continue
        print(f"[{v['payload']}] {v['verdict']}  "
              f"Δwrap={v['delta_wrap_ms']}ms Δnet={v['delta_net_ms']}ms "
              f"Δtotal={v['delta_total_ms']}ms wrap占比={v['wrap_ratio']} "
              f"p99(C/B)={v['p99_C_over_B']} fail(C)={v['fail_rate_C']}")
    if res["noise_blocks"]:
        print(f"\n噪声带告警：{len(res['noise_blocks'])} 组相邻 block 的 p50 相对差 >"
              f"{int(THR['noise']*100)}% → 该时段作废重跑")
        for x in res["noise_blocks"][:5]:
            print(f"  · {x['group']} block {x['blocks']} p50={x['p50']} 差={x['rel_diff']}")
    print(f"\n总体结论：{res['overall']}")
    print("（Δwrap/Δnet 为 p50 差值；判据阈值见 §6.7，属判据参数不属测量结果）")


# ── 自测（工具可用性自测，不是后端实测） ─────────────────────────────────────
def selftest():
    import tempfile
    fails = []
    with tempfile.TemporaryDirectory() as d:
        root = Path(d)
        env = {"run_id": "SELFTEST", "ts_utc": "2026-12-05T00:00:00Z",
               "backend_git_sha": "selftest", "build_profile": "release",
               "wsl": {"present": True}, "kernel": "test", "arch": "x86_64",
               "windows_build": "test", "bwrap": {"version": "0"},
               "userns": {"unprivileged_userns_clone": 1}}
        (root / "env.json").write_text(json.dumps(env), encoding="utf-8")

        # 1) 分位数正确性
        vals = list(range(1, 1001))
        if abs(percentile(vals, 0.50) - 500.5) > 1e-6:
            fails.append(f"p50 计算错：{percentile(vals, 0.5)}")
        if abs(percentile(vals, 0.99) - 990.01) > 0.5:
            fails.append(f"p99 计算错：{percentile(vals, 0.99)}")
        else:
            print("  ok  p50/p99 分位数计算正确（线性插值）")

        # 2) 样本不足必须拒绝出结论（最重要的一条）
        short = root / "short.jsonl"
        short.write_text("\n".join(json.dumps(
            {"block": 1, "path": "A", "payload": "L1", "warm": True, "ms": 100, "exit": 0}
        ) for _ in range(10)), encoding="utf-8")
        r = analyze(short, root / "env.json")
        if r["overall"] != "SAMPLE_INSUFFICIENT":
            fails.append(f"样本不足未拒绝：{r['overall']}")
        else:
            print("  ok  样本不足 → 拒绝出结论")

        # 3) 构造「包装是主因」的数据 → 判据 1 成立
        def mk(n=200):
            out = []
            for p, base in (("A", 4300.0), ("B", 240.0), ("C", 60.0)):
                for i in range(n):
                    out.append({"block": i // 50 + 1, "path": p, "payload": "L2",
                                "warm": True, "ms": base + (i % 7), "exit": 0})
            return out
        big = root / "big.jsonl"
        big.write_text("\n".join(json.dumps(r) for r in mk()), encoding="utf-8")
        res = analyze(big, root / "env.json")
        l2 = next(v for v in res["verdicts"] if v["payload"] == "L2")
        if l2["verdict"] != "WRAP_IS_ROOT_CAUSE":
            fails.append(f"判据 1 未成立（得到 {l2['verdict']}，Δwrap={l2.get('delta_wrap_ms')}）")
        else:
            print(f"  ok  判据1 成立（Δwrap={l2['delta_wrap_ms']}ms，wrap占比={l2['wrap_ratio']}）")

        # 4) 缺 env.json 必须拒绝
        res2 = analyze(big, root / "nope.json")
        if not res2["problems"]:
            fails.append("缺 env.json 未拒绝")
        else:
            print("  ok  缺 env.json → 拒绝出结论")

        # 5) 非法 JSON 行必须报错而不是静默丢
        bad = root / "bad.jsonl"
        bad.write_text('{"path":"A","payload":"L1","ms":1}\nnot json\n', encoding="utf-8")
        res3 = analyze(bad, root / "env.json")
        if not any("非法 JSON" in p for p in res3["problems"]):
            fails.append("非法 JSON 行未报错")
        else:
            print("  ok  非法 JSON 行被报出，不静默丢弃")

    print()
    if fails:
        print("自测失效：")
        for f in fails:
            print("  ·", f)
        return 1
    print("自测全过。（注意：自测用的是构造数据，只证明工具算法对，不构成任何后端性能证据）")
    return 0


def main(argv=None):
    ap = argparse.ArgumentParser(description="M0 性能基线分析器")
    ap.add_argument("--raw", default=None)
    ap.add_argument("--env", default=None)
    ap.add_argument("--json", action="store_true")
    ap.add_argument("--selftest", action="store_true")
    a = ap.parse_args(argv)

    if a.selftest:
        return selftest()
    if not a.raw:
        ap.error("--raw 必填（或用 --selftest）")
    raw = Path(a.raw)
    if not raw.is_file():
        print(f"raw.jsonl 不存在：{raw}", file=sys.stderr)
        return 2
    env = Path(a.env) if a.env else raw.parent / "env.json"
    res = analyze(raw, env)
    report(res, as_json=a.json)
    if res["problems"]:
        return 2
    if res["overall"] == "SAMPLE_INSUFFICIENT":
        print("\n样本不足，拒绝出结论（§6.3 要求每格 ≥200 有效样本）。", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
