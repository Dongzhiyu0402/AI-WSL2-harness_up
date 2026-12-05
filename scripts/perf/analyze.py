#!/usr/bin/env python3
"""M0 性能基线分析器（纯标准库）。

`docs/07-测试与门禁.md` §6.8：性能结论必须能由「env.json + 基线数据 + 本脚本输出」复现，
缺一不许出结论。

输入（二选一，按扩展名判）：
    evidence/m0-baseline-<ts>.csv     ← scripts/setup/02-m0-baseline.ps1 的产物（首选）
    raw.jsonl                         ← 等价的逐行 JSON

必需列 / 字段：
    arm | path        四臂之一：A_wrap / B_direct / C_wsl / D_backend
    payload           L1 / L2 / L3
    block             1..N
    warm              true/false
    ms                浮点毫秒（该臂未跑时写 SKIPPED）
    exit              退出码（非 0 计为失败样本，不进分位数）

关于 `warm` 列（**最容易读反的一列，读反的后果是静默丢数据**）：
    warm=true  = 已预热、**计入统计**（预热样本本来就不该写进 CSV）
    warm=false = 不计入统计
    本脚本只统计 warm=true。若整列都写成 false，它会把几百行全部丢弃、
    三档全判 SAMPLE_INSUFFICIENT —— 而真相是「列语义写反了」。
    为此有护栏：某 (arm,payload) 有数据行但 warm 全为 false 时，
    直接报 ALL_ROWS_WARM_FALSE，不再让人去查「是不是跑得不够多」。
    建议上游把该列改名 post_warmup —— 名字对了，误读就没有了。

四臂（§6.1）：
    A_wrap     Windows 原生 → pwsh -NoLogo -NoProfile 包装 → 目标（现状）
    B_direct   Windows 原生 → CreateProcess 直连（理论下界）
    C_wsl      Windows → wsl.exe 直通（不经我们的后端）
    D_backend  Windows → 本后端（WSL2 常驻 agent）→ bwrap → 目标

四量（§6.7）：
    Δ_wrap    = p50(A) − p50(B)     包装固定开销
    Δ_wsl     = p50(B) − p50(C)     WSL2 边界本身净收益（负 = WSL 更慢）
    Δ_backend = p50(C) − p50(D)     我们后端额外代价（M0 无 D，N/A）
    Δ_total   = p50(A) − p50(可用的最右臂)

硬规则（本脚本最重要的行为）：
    · 样本 < 200 → 拒绝出结论（exit 2）
    · env.json 缺失或缺字段 → 拒绝出结论（exit 2）
    · D_backend 标 SKIPPED/缺 → **不参与计算**，绝不当 0（当 0 会算出一个假收益）

用法:
    python3 scripts/perf/analyze.py --raw evidence/m0-baseline-<ts>.csv --env evidence/env.json
    python3 scripts/perf/analyze.py --raw ... --env ... --json
    python3 scripts/perf/analyze.py --selftest

退出码: 0 出结论 / 2 拒绝出结论 / 1 自测失效
"""
from __future__ import annotations

import argparse
import csv
import json
import math
import statistics
import sys
from pathlib import Path

# ── 判据阈值（§6.7）。判据参数，不是测量结果；改动须用户拍板进 DECISIONS.md。
THR = {
    "n_min": 200,
    "wrap_ratio": 0.60,
    "wrap_p50": 1500.0,
    "wrap_p95": 2000.0,
    "wsl_min": 300.0,          # Δ_wsl 下限（原 Δ_net）
    "p99_ratio_max": 1.20,
    "fail_rate_max": 0.005,
    "noise": 0.05,
    "backend_max": 50.0,       # M2 才生效
    # ── L4（真实工作负载）独立阈值。语义不同：L1–L3 比"创建进程的代价"，
    #    L4 比"做一件真事的代价"，所以不许套用上面的判据。
    "l4_n_min": 20,            # 探索性下限；<100 一律不许对外引用"提速"
    "l4_citable_n": 100,       # 可对外引用的最低样本量
    "l4_win": 0.80,            # C/B ≤ 0.80 → 该条算赢
    "l4_lose": 1.25,           # C/B ≥ 1.25 → 该条算输
    "l4_great": 0.60,          # 至少要有一条实质改善（≤0.60）
    "l4_veto": 1.50,           # 任一条 ≥1.50 → 否决 PROMISING（场景分裂）
    "l4_min_wins": 3,          # 至少 3 条赢
}

ARM_ALIAS = {
    "a": "A", "a_wrap": "A", "wrap": "A",
    "b": "B", "b_direct": "B", "direct": "B",
    "c": "C", "c_wsl": "C",
    "d": "D", "d_backend": "D", "backend": "D",
}
ARM_LABEL = {"A": "A_wrap", "B": "B_direct", "C": "C_wsl", "D": "D_backend"}
PATHS = ("A", "B", "C", "D")
DECISION_ARMS = ("A", "B", "C")          # M0 判定只需这三臂
PAYLOADS = ("L1", "L2", "L3")
# L4 = 真实工作负载，payload 用命令 id。臂语义相同（A_wrap/B_direct/C_wsl），
# 但判据不同 —— 走 judge_l4()，不许套 L1–L3 的 Δ_wrap/Δ_wsl。
L4_PAYLOADS = ("list", "grep", "gitst", "gitlog", "tar", "python")
ALL_PAYLOADS = PAYLOADS + L4_PAYLOADS
SKIP_TOKENS = {"skipped", "skip", "n/a", "na", "", "none", "null"}


# ── 统计 ────────────────────────────────────────────────────────────────────
def percentile(v, q):
    """线性插值分位数（与 numpy 默认一致）。要求 v 已升序且非空。"""
    if not v:
        return float("nan")
    if len(v) == 1:
        return float(v[0])
    pos = q * (len(v) - 1)
    lo, hi = int(math.floor(pos)), int(math.ceil(pos))
    if lo == hi:
        return float(v[lo])
    frac = pos - lo
    return float(v[lo] * (1 - frac) + v[hi] * frac)


def describe(vals):
    v = sorted(vals)
    if not v:
        return {"n": 0}
    q1, q3 = percentile(v, 0.25), percentile(v, 0.75)
    return {"n": len(v),
            "p50": round(percentile(v, 0.50), 1),
            "p90": round(percentile(v, 0.90), 1),
            "p95": round(percentile(v, 0.95), 1),
            "p99": round(percentile(v, 0.99), 1),
            "max": round(v[-1], 1), "min": round(v[0], 1),
            "iqr": round(q3 - q1, 1),
            "std": round(statistics.pstdev(v), 1) if len(v) > 1 else 0.0}


# ── 读入 ────────────────────────────────────────────────────────────────────
def norm_arm(raw):
    if raw is None:
        return None
    return ARM_ALIAS.get(str(raw).strip().lower())


def norm_row(d):
    """CSV/JSON 行 → 统一记录。返回 (record|None, 错误|None, 是否该臂标了 SKIPPED)。"""
    arm_raw = d.get("arm") or d.get("path")
    arm = norm_arm(arm_raw)
    if arm is None:
        return None, f"臂名无法识别：{arm_raw!r}", False
    ms_raw = d.get("ms")
    if isinstance(ms_raw, str):
        ms_raw = ms_raw.strip()
    if ms_raw is None or str(ms_raw).strip().lower() in SKIP_TOKENS:
        return None, None, True          # 该臂本次未跑（M0 的 D_backend 就是这种）
    try:
        ms = float(ms_raw)
    except (TypeError, ValueError):
        return None, f"ms 不是数字：{ms_raw!r}", False
    raw_payload = str(d.get("payload") or "").strip()
    payload = raw_payload.upper() if raw_payload.upper() in PAYLOADS else raw_payload.lower()
    if payload in PAYLOADS:
        pset = "l1l3"
    elif payload in L4_PAYLOADS:
        pset = "l4"
    else:
        return None, (f"payload 非法：{raw_payload!r}"
                      f"（L1–L3 或 L4 的 {list(L4_PAYLOADS)}）"), False
    try:
        exit_code = int(d.get("exit") or 0)
    except (TypeError, ValueError):
        exit_code = 0
    warm = str(d.get("warm", "true")).strip().lower() not in ("false", "0", "no")
    return {"arm": arm, "payload": payload, "set": pset,
            "block": str(d.get("block") or ""),
            "warm": warm, "ms": ms, "exit": exit_code}, None, False


def load_rows(path: Path):
    rows, errors, skipped = [], [], set()
    if path.suffix.lower() == ".csv":
        with path.open(newline="", encoding="utf-8-sig") as fh:
            for i, d in enumerate(csv.DictReader(fh), 2):
                rec, err, skip = norm_row(d)
                if err:
                    errors.append(f"{path.name}:{i} {err}")
                elif skip:
                    a = norm_arm(d.get("arm") or d.get("path"))
                    if a:
                        skipped.add(a)
                else:
                    rows.append(rec)
    else:
        for i, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            if not line.strip():
                continue
            try:
                d = json.loads(line)
            except json.JSONDecodeError as e:
                errors.append(f"{path.name}:{i} 非法 JSON（{e}）")
                continue
            rec, err, skip = norm_row(d)
            if err:
                errors.append(f"{path.name}:{i} {err}")
            elif skip:
                a = norm_arm(d.get("arm") or d.get("path"))
                if a:
                    skipped.add(a)
            else:
                rows.append(rec)
    return rows, errors, skipped


def load_env(path: Path):
    """env.json 是「结论可复现」的前提（§7.6 定了它必须含哪几项）。"""
    required = ["run_id", "ts_utc", "backend_git_sha", "build_profile",
                "wsl", "kernel", "arch", "windows_build", "bwrap", "userns"]
    if not path or not path.is_file():
        return None, [f"env.json 不存在：{path} → 拒绝出结论"]
    try:
        env = json.loads(path.read_text(encoding="utf-8"))
    except json.JSONDecodeError as e:
        return None, [f"env.json 非法 JSON：{e}"]
    miss = [k for k in required if k not in env]
    errs = [f"env.json 缺字段 {miss} → 环境未固定，结论不可复现"] if miss else []
    return env, errs


# ── 判定 ────────────────────────────────────────────────────────────────────
def judge(desc, fail_rates, skipped, warm_false_only=()):
    out = []
    for payload in PAYLOADS:
        # 先查列语义：有数据却全被 warm=false 滤掉，是最常见的一类"假样本不足"
        bad_warm = [ARM_LABEL[a] for a in DECISION_ARMS if (a, payload) in warm_false_only]
        if bad_warm:
            out.append({"payload": payload, "verdict": "ALL_ROWS_WARM_FALSE",
                        "detail": f"{bad_warm} 有数据但 warm 全为 false → "
                                  "warm=true 才计入统计；多半是列语义写反（建议改名为 post_warmup）"})
            continue

        keys = {a: (a, payload, True) for a in DECISION_ARMS}
        short = [ARM_LABEL[a] for a in DECISION_ARMS
                 if desc.get(keys[a], {}).get("n", 0) < THR["n_min"]]
        if short:
            got = {ARM_LABEL[a]: desc.get((a, payload, True), {}).get("n", 0) for a in PATHS}
            out.append({"payload": payload, "verdict": "SAMPLE_INSUFFICIENT",
                        "detail": f"样本不足（每臂需 ≥{THR['n_min']}）：{got}"})
            continue

        a, b, c = (desc[keys[x]] for x in ("A", "B", "C"))
        d = desc.get(("D", payload, True), {})
        d_ok = d.get("n", 0) >= THR["n_min"]
        d_wrap = a["p50"] - b["p50"]
        d_wsl = b["p50"] - c["p50"]
        right = d if d_ok else c
        d_total = a["p50"] - right["p50"]
        wrap_ratio = (d_wrap / d_total) if d_total else float("nan")
        fr = fail_rates.get(("C", payload, True), 0.0)

        j1 = (d_total != 0 and wrap_ratio >= THR["wrap_ratio"]
              and d_wrap >= THR["wrap_p50"] and a["p95"] - b["p95"] >= THR["wrap_p95"])
        j2 = (d_wsl >= THR["wsl_min"] and c["p99"] <= THR["p99_ratio_max"] * b["p99"]
              and fr <= THR["fail_rate_max"])
        if j1:
            v = "WRAP_IS_ROOT_CAUSE"
        elif j2:
            v = "WSL2_WORTH_IT"
        elif d_wsl < 100.0:
            v = "NOT_WORTH_IT"
        else:
            v = "INCONCLUSIVE"

        row = {"payload": payload, "verdict": v,
               "delta_wrap_ms": round(d_wrap, 1),
               "delta_wsl_ms": round(d_wsl, 1),
               "delta_total_ms": round(d_total, 1),
               "delta_total_basis": ARM_LABEL["D"] if d_ok else ARM_LABEL["C"],
               "wrap_ratio": None if math.isnan(wrap_ratio) else round(wrap_ratio, 3),
               "p99_C_over_B": round(c["p99"] / b["p99"], 3) if b["p99"] else None,
               "fail_rate_C": round(fr, 5),
               "judge": {"1_wrap_root_cause": j1, "2_wsl2_worth_it": j2},
               "evidence": {"A": a, "B": b, "C": c}}
        if d_ok:
            db = c["p50"] - d["p50"]
            row["delta_backend_ms"] = round(db, 1)
            row["judge"]["3_backend_within_budget"] = db <= THR["backend_max"]
        elif "D" in skipped or ("D", payload, True) not in desc:
            # 两种情形都算「D 未参与」：显式标 SKIPPED，或整列缺失。
            # 都必须留一条 note —— 否则契约自测的「D 未被当 0」这条断言会静默降级成 note。
            row["delta_backend_ms"] = None
            row["note"] = "D_backend 本次 SKIPPED 或缺失（M0 正常），未参与计算 —— 不当 0"
        out.append(row)

    prio = {"WRAP_IS_ROOT_CAUSE": 0, "WSL2_WORTH_IT": 1, "NOT_WORTH_IT": 2,
            "INCONCLUSIVE": 3, "ALL_ROWS_WARM_FALSE": 4, "SAMPLE_INSUFFICIENT": 5}
    worst = min(out, key=lambda x: prio[x["verdict"]])["verdict"] if out else "SAMPLE_INSUFFICIENT"
    return out, worst


def judge_l4(desc, fail_rates, warm_false_only=(), thr=None):
    """L4 判定：只算 C/B 比值，不掺 Δ_wrap/Δ_wsl。

    判定链（全部满足才 PROMISING）：
      ① 赢的条数 ≥ l4_min_wins，且每条赢的 C/B ≤ l4_win；
      ② 至少一条实质改善（C/B ≤ l4_great）；
      ③ 没有任何一条 C/B ≥ l4_veto（否则是"场景分裂"，不是普遍收益）。
    N < l4_citable_n 时结论前缀 EXPLORATORY：**不许对外引用"提速"**。
    """
    t = dict(THR if thr is None else thr)
    rows, wins, loses = [], 0, 0
    for payload in L4_PAYLOADS:
        b = desc.get(("B", payload, True), {})
        c = desc.get(("C", payload, True), {})
        if (("B", payload) in warm_false_only) or (("C", payload) in warm_false_only):
            rows.append({"payload": payload, "verdict": "ALL_ROWS_WARM_FALSE",
                         "detail": "warm 全为 false，列语义可能写反"})
            continue
        if b.get("n", 0) < t["l4_n_min"] or c.get("n", 0) < t["l4_n_min"]:
            rows.append({"payload": payload, "verdict": "SAMPLE_INSUFFICIENT",
                         "detail": f"B/C 各需 ≥{t['l4_n_min']}：B={b.get('n',0)} C={c.get('n',0)}"})
            continue
        ratio = c["p50"] / b["p50"] if b["p50"] else float("nan")
        if ratio <= t["l4_win"]:
            v = "WIN"
            wins += 1
        elif ratio >= t["l4_lose"]:
            v = "LOSE"
            loses += 1
        else:
            v = "FLAT"
        rows.append({"payload": payload, "verdict": v,
                     "c_over_b": round(ratio, 3),
                     "B_p50": b["p50"], "C_p50": c["p50"],
                     "B_n": b.get("n", 0), "C_n": c.get("n", 0),
                     "fail_rate_C": round(fail_rates.get(("C", payload, True), 0.0), 5)})

    judged = [r for r in rows if r["verdict"] in ("WIN", "LOSE", "FLAT")]
    n_min = min([r["B_n"] for r in judged] + [r["C_n"] for r in judged]) if judged else 0
    great = any(r["c_over_b"] <= t["l4_great"] for r in judged)
    veto = any(r["c_over_b"] >= t["l4_veto"] for r in judged)
    ok = (wins >= t["l4_min_wins"]) and great and not veto and bool(judged)
    verdict = "PROMISING" if ok else ("NOT_WORTH_IT" if judged else "INCONCLUSIVE")
    if verdict == "PROMISING" and n_min < t["l4_citable_n"]:
        verdict = "EXPLORATORY_PROMISING"     # 方向对，但不许对外引用"提速"
    return {"rows": rows, "wins": wins, "loses": loses,
            "great_present": great, "veto_hit": veto,
            "n_min": n_min, "citable": n_min >= t["l4_citable_n"],
            "verdict": verdict, "thresholds": {k: v for k, v in t.items() if k.startswith("l4_")}}


def analyze(raw: Path, env: Path):
    env_data, problems = load_env(env)
    rows, errs, skipped = load_rows(raw)
    problems += errs
    if not rows:
        problems.append("基线数据无任何有效样本")

    # 硬规则（§6.8）：**非 0 退出不进分位数**。它们只计数、单列，绝不混进 p50。
    # 2026-12-05 就因为把 exit=1 的样本算进 p50，表格上出现了一个漂亮但无效的
    # `L2 A_wrap 308.6ms` —— 这是那一轮唯一的假数据来源。
    buckets, fails = {}, {}
    for r in rows:
        k = (r["arm"], r["payload"], r["warm"])
        if r["exit"] == 0:
            buckets.setdefault(k, []).append(r["ms"])
        else:
            fails[k] = fails.get(k, 0) + 1
    fail_rates = {k: fails.get(k, 0) / max(1, fails.get(k, 0) + len(buckets.get(k, [])))
                  for k in set(list(buckets) + list(fails))}
    desc = {k: describe(v) for k, v in buckets.items()}

    # 列语义护栏：某 (arm,payload) 出现数据行，但 warm 集合只有 {False}
    seen_warm = {}
    for r in rows:
        seen_warm.setdefault((r["arm"], r["payload"]), set()).add(r["warm"])
    warm_false_only = {k for k, v in seen_warm.items() if v == {False}}
    if warm_false_only:
        groups = ", ".join(f"{ARM_LABEL.get(a, a)}/{pl}" for a, pl in sorted(warm_false_only))
        problems.append(
            f"ALL_ROWS_WARM_FALSE：{groups} 有数据行但 warm 全为 false。"
            "warm=true 表示「已预热、计入统计」，预热样本本不该写进 CSV；"
            "此处多半是把这一列读反了（读反只会静默丢数据，不会报错）。"
            "建议上游把列名改成 post_warmup，用名字防误读。")
    verdicts, overall = judge(desc, fail_rates, skipped, warm_false_only)

    l4 = None
    if any(r["set"] == "l4" for r in rows):
        l4 = judge_l4(desc, fail_rates, warm_false_only)

    noise = []
    by_block = {}
    for r in rows:
        if r["exit"] != 0:
            continue
        by_block.setdefault((r["arm"], r["payload"], r["warm"], r["block"]), []).append(r["ms"])
    groups = {}
    for k, v in by_block.items():
        groups.setdefault(k[:3], []).append((k[3], describe(v)["p50"]))
    for k, lst in groups.items():
        lst.sort(key=lambda x: x[0])
        for (b1, p1), (b2, p2) in zip(lst, lst[1:]):
            if p1 and abs(p2 - p1) / p1 > THR["noise"]:
                noise.append({"group": [ARM_LABEL.get(k[0], k[0])] + list(k[1:]),
                              "blocks": [b1, b2], "p50": [p1, p2],
                              "rel_diff": round(abs(p2 - p1) / p1, 3)})

    return {"env": env_data, "n_rows": len(rows),
            "n_valid": sum(len(v) for v in buckets.values()),
            "arms_present": sorted({ARM_LABEL[k[0]] for k in buckets}),
            "arms_skipped": sorted(ARM_LABEL.get(a, a) for a in skipped),
            "describe": {"|".join([ARM_LABEL.get(k[0], k[0])] + list(map(str, k[1:]))): v
                         for k, v in desc.items()},
            "fail_rates": {"|".join([ARM_LABEL.get(k[0], k[0])] + list(map(str, k[1:]))): round(v, 5)
                           for k, v in fail_rates.items()},
            "verdicts": verdicts, "overall": overall,
            "l4": l4,
            "excluded_nonzero_exit": {"|".join([ARM_LABEL.get(k[0], k[0]),
                                                str(k[1]), str(k[2])]): v
                                      for k, v in sorted(fails.items())},
            "noise_blocks": noise, "problems": problems, "thresholds": THR}


def report(res, as_json=False):
    if as_json:
        print(json.dumps(res, ensure_ascii=False, indent=2))
        return
    if res["problems"]:
        print("拒绝出结论，先修以下问题：")
        for p in res["problems"]:
            print("  ·", p)
        print("\n（§9 证据规范：env.json 缺失、样本不足或数据格式错时，性能结论无效。"
              "不是「大概没问题」。）")
        return
    print(f"run_id={res['env'].get('run_id')}  有效样本 {res['n_valid']} 条")
    print(f"臂：present={res['arms_present']}  skipped={res['arms_skipped']}")
    print("-" * 100)
    print(f"{'臂|载荷|warm':<26}{'n':>6}{'p50':>9}{'p90':>9}{'p95':>9}{'p99':>9}{'max':>9}")
    for k, v in sorted(res["describe"].items()):
        print(f"{k:<26}{v.get('n',0):>6}{v.get('p50',0):>9}{v.get('p90',0):>9}"
              f"{v.get('p95',0):>9}{v.get('p99',0):>9}{v.get('max',0):>9}")
    print("-" * 100)
    for v in res["verdicts"]:
        if v["verdict"] == "SAMPLE_INSUFFICIENT":
            print(f"[{v['payload']}] 样本不足 — {v['detail']}")
            continue
        print(f"[{v['payload']}] {v['verdict']}  "
              f"Δwrap={v['delta_wrap_ms']}ms Δwsl={v['delta_wsl_ms']}ms "
              f"Δtotal={v['delta_total_ms']}ms(基于 {v['delta_total_basis']}) "
              f"wrap占比={v['wrap_ratio']} p99(C/B)={v['p99_C_over_B']} fail(C)={v['fail_rate_C']}")
        if v.get("delta_backend_ms") is not None:
            flag = "超标" if v["delta_backend_ms"] > THR["backend_max"] else "在预算内"
            print(f"          Δbackend={v['delta_backend_ms']}ms（{flag}）")
        elif v.get("note"):
            print(f"          {v['note']}")
    if res["noise_blocks"]:
        print(f"\n噪声带告警：{len(res['noise_blocks'])} 组相邻 block 的 p50 相对差 >"
              f"{int(THR['noise']*100)}% → 该时段作废重跑")
        for x in res["noise_blocks"][:5]:
            print(f"  · {x['group']} block {x['blocks']} p50={x['p50']} 差={x['rel_diff']}")
    if res.get("excluded_nonzero_exit"):
        print(f"\n排除的样本（非 0 退出，不进分位数）："
              f"{res['excluded_nonzero_exit']}")

    l4 = res.get("l4")
    if l4:
        print("\n" + "=" * 100)
        print("L4 真实工作负载（独立判据：只算 C/B 比值，不掺 Δ_wrap/Δ_wsl）")
        print("-" * 100)
        print(f"{'payload':<12}{'B_p50':>10}{'C_p50':>10}{'C/B':>8}  verdict")
        for r in l4["rows"]:
            if "c_over_b" in r:
                print(f"{r['payload']:<12}{r['B_p50']:>10}{r['C_p50']:>10}"
                      f"{r['c_over_b']:>8}  {r['verdict']}")
            else:
                print(f"{r['payload']:<12}{'-':>10}{'-':>10}{'-':>8}  {r['verdict']}")
        print(f"\n赢 {l4['wins']} / 输 {l4['loses']} · 实质改善(≤{l4['thresholds']['l4_great']})="
              f"{l4['great_present']} · 否决(≥{l4['thresholds']['l4_veto']})={l4['veto_hit']} · "
              f"最小 N={l4['n_min']}")
        print(f"L4 结论：{l4['verdict']}")
        if not l4["citable"]:
            print(f"** 探索性结论：N={l4['n_min']} < {l4['thresholds']['l4_citable_n']}，"
                  "不许对外引用「提速」，也不许单独引用某一条的最好成绩。")
        print("=" * 100)

    print(f"\n总体结论：{res['overall']}")
    print("（Δ 均为 p50 差值；判据阈值见 §6.7，属判据参数不属测量结果）")


# ── 自测（工具可用性，不是后端实测） ─────────────────────────────────────────
def selftest():
    import tempfile
    fails = []

    env_obj = {"run_id": "SELFTEST", "ts_utc": "2026-12-05T00:00:00Z",
               "backend_git_sha": "selftest", "build_profile": "release",
               "wsl": {"present": True}, "kernel": "test", "arch": "x86_64",
               "windows_build": "test", "bwrap": {"version": "0"},
               "userns": {"unprivileged_userns_clone": 1}}

    with tempfile.TemporaryDirectory() as d:
        root = Path(d)
        (root / "env.json").write_text(json.dumps(env_obj), encoding="utf-8")

        vals = list(range(1, 1001))
        if abs(percentile(vals, 0.50) - 500.5) > 1e-6:
            fails.append(f"p50 算错：{percentile(vals, 0.5)}")
        else:
            print("  ok  p50 分位数正确")

        csv_path = root / "m0.csv"
        with csv_path.open("w", newline="", encoding="utf-8") as fh:
            w = csv.writer(fh)
            w.writerow(["arm", "payload", "block", "warm", "ms", "exit"])
            for arm, base in (("A_wrap", 4300.0), ("B_direct", 240.0), ("C_wsl", 60.0)):
                for i in range(200):
                    w.writerow([arm, "L2", i // 50 + 1, "true", base + (i % 7), 0])
            w.writerow(["D_backend", "L2", 1, "true", "SKIPPED", 0])
        res = analyze(csv_path, root / "env.json")
        l2 = next((v for v in res["verdicts"] if v["payload"] == "L2"), None)
        if not l2 or l2["verdict"] != "WRAP_IS_ROOT_CAUSE":
            fails.append(f"四臂判定失败：{l2 and l2['verdict']}")
        else:
            print(f"  ok  四臂 CSV 判 WRAP_IS_ROOT_CAUSE（Δwrap={l2['delta_wrap_ms']}ms）")
        if l2 and l2.get("delta_backend_ms") is not None:
            fails.append("D 臂 SKIPPED 却参与计算（被当成 0）")
        else:
            print("  ok  D_backend=SKIPPED 未被当成 0")

        short = root / "short.csv"
        short.write_text("arm,payload,block,warm,ms,exit\n" +
                         "\n".join(["A_wrap,L1,1,true,100,0"] * 10), encoding="utf-8")
        if analyze(short, root / "env.json")["overall"] != "SAMPLE_INSUFFICIENT":
            fails.append("样本不足未拒绝")
        else:
            print("  ok  样本不足 → 拒绝出结论")

        if not analyze(csv_path, root / "nope.json")["problems"]:
            fails.append("缺 env.json 未拒绝")
        else:
            print("  ok  缺 env.json → 拒绝出结论")

        # 列语义写反（warm 全 false）必须报 ALL_ROWS_WARM_FALSE，而不是"样本不足"
        flipped = root / "flipped.csv"
        with flipped.open("w", newline="", encoding="utf-8") as fh:
            w = csv.writer(fh)
            w.writerow(["arm", "payload", "block", "warm", "ms", "exit"])
            for arm, base in (("A_wrap", 4300.0), ("B_direct", 240.0), ("C_wsl", 60.0)):
                for i in range(200):
                    w.writerow([arm, "L2", i // 50 + 1, "false", base + (i % 7), 0])
        fres = analyze(flipped, root / "env.json")
        if fres["overall"] != "ALL_ROWS_WARM_FALSE":
            fails.append(f"warm 全 false 未报 ALL_ROWS_WARM_FALSE（得到 {fres['overall']}）")
        elif not any("ALL_ROWS_WARM_FALSE" in p for p in fres["problems"]):
            fails.append("warm 全 false 未写进 problems，报告会只显示「样本不足」")
        else:
            print("  ok  warm 全 false → ALL_ROWS_WARM_FALSE（不是 SAMPLE_INSUFFICIENT）")

        bad = root / "bad.csv"
        bad.write_text("arm,payload,block,warm,ms,exit\nA_wrap,L1,1,true,abc,0\n",
                       encoding="utf-8")
        if not any("ms 不是数字" in p for p in analyze(bad, root / "env.json")["problems"]):
            fails.append("非法 ms 未报")
        else:
            print("  ok  非法 ms 被报出")

        # L4：六条命令 id 必须被接收，且走独立判据（不掺 Δ_wrap）
        def l4_csv(path, ratios, n=20):
            with path.open("w", newline="", encoding="utf-8") as fh:
                w = csv.writer(fh)
                w.writerow(["arm", "payload", "block", "warm", "ms", "exit"])
                for pl, ratio in ratios.items():
                    for i in range(n):
                        w.writerow(["B_direct", pl, i // 5 + 1, "true", 100.0 + (i % 5), 0])
                        w.writerow(["C_wsl", pl, i // 5 + 1, "true", 100.0 * ratio + (i % 5), 0])
            return path

        win_ratios = {"list": 0.50, "grep": 0.60, "gitst": 0.70,
                      "gitlog": 0.75, "tar": 1.20, "python": 0.90}
        p4 = l4_csv(root / "l4.csv", win_ratios)
        r4 = analyze(p4, root / "env.json")
        got = (r4.get("l4") or {}).get("verdict")
        if got != "EXPLORATORY_PROMISING":
            fails.append(f"L4 探索性判定错：{got}（期望 EXPLORATORY_PROMISING）")
        elif (r4["l4"]["wins"], r4["l4"]["n_min"]) != (4, 20):
            fails.append(f"L4 计数错：wins={r4['l4']['wins']} n_min={r4['l4']['n_min']}")
        else:
            print("  ok  L4 六命令 id 被接收，4 赢→EXPLORATORY_PROMISING（N=20 不可引用）")

        p4b = l4_csv(root / "l4b.csv", win_ratios, n=120)
        got_b = (analyze(p4b, root / "env.json").get("l4") or {}).get("verdict")
        if got_b != "PROMISING":
            fails.append(f"L4 N≥100 应可引用：{got_b}")
        else:
            print("  ok  L4 N=120 → PROMISING（可引用）")

        veto_ratios = dict(win_ratios, tar=2.00)
        got_v = (analyze(l4_csv(root / "l4v.csv", veto_ratios, n=120),
                         root / "env.json").get("l4") or {}).get("verdict")
        if got_v != "NOT_WORTH_IT":
            fails.append(f"L4 否决条款未生效：{got_v}")
        else:
            print("  ok  L4 任一条 ≥1.50 → 否决（场景分裂不算普遍收益）")

        alt = root / "alt.csv"
        alt.write_text("arm,payload,block,warm,ms,exit\n"
                       "a_wrap,L1,1,TRUE,100,0\nB_DIRECT,L1,1,true,50,0\nc,L1,1,true,10,0\n",
                       encoding="utf-8")
        present = set(analyze(alt, root / "env.json")["arms_present"])
        if {"A_wrap", "B_direct", "C_wsl"} - present:
            fails.append(f"臂名别名归一失败：{present}")
        else:
            print("  ok  臂名别名/大小写归一正确")

    print()
    if fails:
        print("自测失效：")
        for f in fails:
            print("  ·", f)
        return 1
    print("自测全过。（构造数据只证明工具算法对，不构成任何后端性能证据）")
    return 0


def main(argv=None):
    ap = argparse.ArgumentParser(description="M0 性能基线分析器（四臂）")
    ap.add_argument("--raw", default=None, help="基线 CSV 或 JSONL")
    ap.add_argument("--env", default=None, help="env.json（默认与 raw 同目录）")
    ap.add_argument("--json", action="store_true")
    ap.add_argument("--selftest", action="store_true")
    ap.add_argument("--l4-win", type=float, default=THR["l4_win"])
    ap.add_argument("--l4-lose", type=float, default=THR["l4_lose"])
    ap.add_argument("--l4-great", type=float, default=THR["l4_great"])
    ap.add_argument("--l4-veto", type=float, default=THR["l4_veto"])
    ap.add_argument("--l4-min-wins", type=int, default=THR["l4_min_wins"])
    a = ap.parse_args(argv)

    if a.selftest:
        return selftest()
    THR.update({"l4_win": a.l4_win, "l4_lose": a.l4_lose, "l4_great": a.l4_great,
                "l4_veto": a.l4_veto, "l4_min_wins": a.l4_min_wins})
    if not a.raw:
        ap.error("--raw 必填（或用 --selftest）")
    raw = Path(a.raw)
    if not raw.is_file():
        print(f"基线文件不存在：{raw}", file=sys.stderr)
        return 2
    env = Path(a.env) if a.env else raw.parent / "env.json"
    res = analyze(raw, env)
    report(res, as_json=a.json)
    if res["problems"]:
        return 2
    l4 = res.get("l4")
    l4_ok = bool(l4) and l4["verdict"] in ("PROMISING", "EXPLORATORY_PROMISING",
                                           "NOT_WORTH_IT", "INCONCLUSIVE")
    if res["overall"] == "SAMPLE_INSUFFICIENT" and not l4_ok:
        print("\n样本不足，拒绝出结论（§6.3 要求每臂每载荷 ≥200 有效样本；"
              "L4 另需 ≥20/≥100）。", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
