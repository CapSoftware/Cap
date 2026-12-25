"""Noise envelopes and verdicts for proof rows.

A baseline measures the base build as two arms, A and B: the same binaries
from two folders, interleaved in random order. For a performance metric the
envelope is the widest of

    the A/B gap (|median A - median B| / median)
    the interquartile spread of every A and B rep / median
    FLOOR_PCT

so it is the change this machine shows when nothing changed. An exact metric
must give one value across every A and B rep; when it does not, it is marked
nondeterministic on that machine and never fails a proof.

A head is a REGRESSION on a metric when its median is worse than the base's
by more than the envelope and most head reps are worse than the base median;
IMPROVED is the same in the other direction; anything else is SAME.
"""

import statistics

FLOOR_PCT = 1.0
# A timing metric whose same-binary envelope on a machine is wider than this
# cannot gate there: it is reported (WATCH when it moves), never triggers a
# re-measure and never fails a proof on its own. On hosted VMs that is CPU
# and memory; the minis measure them.
NOISY_PCT = 10.0
# Resource use on shared hosted runners drifts across hours and runners by
# more than one run's envelope (main measured against main moved CPU up to
# +64%, memory +24% and Notes drain +48% on 12-07). There a change up to the
# limit below is reported, not gated; beyond it, it still fails. A worker
# mini gates it at its envelope.
REPORT_ONLY_HOSTED = {"cpu_s": 100.0, "cpu_s_per_s": 100.0, "drain_ms": 100.0,
                      "rss_mb_median": 50.0, "peak_rss_mb": 50.0}
HOSTED_MACHINES = ("blacksmith", "meetings-reliability")


def past_bound(name, kind, changes):
    """True when any change (in %, against stored main or main measured now)
    is worse than the hosted bound for this metric."""
    bound = REPORT_ONLY_HOSTED.get(name)
    if bound is None:
        return False
    sign = 1 if kind == "lower" else -1
    return any(c is not None and sign * c > bound for c in changes)


def report_only(name, machine, change=None):
    """True when this metric's change is reported, not gated, on machine.
    Without a change, whether the metric is report-only there at all."""
    if name not in REPORT_ONLY_HOSTED or not str(machine or "").startswith(HOSTED_MACHINES):
        return False
    return change is None or abs(change) <= REPORT_ONLY_HOSTED[name]


def precise(summary):
    return summary.get("kind") != "equal" and summary.get("envelope_pct", 0) <= NOISY_PCT


def quantile(values, q):
    ordered = sorted(values)
    if len(ordered) == 1:
        return ordered[0]
    pos = (len(ordered) - 1) * q
    low = int(pos)
    high = min(low + 1, len(ordered) - 1)
    return ordered[low] + (ordered[high] - ordered[low]) * (pos - low)


def summarize_perf(a, b):
    values = list(a) + list(b)
    median = statistics.median(values)
    scale = abs(median) if median else 1.0
    aa = abs(statistics.median(a) - statistics.median(b)) / scale * 100 if a and b else 0.0
    iqr = (quantile(values, 0.75) - quantile(values, 0.25)) / scale * 100
    return {
        "median": round(median, 6),
        "a": a,
        "b": b,
        "aa_pct": round(aa, 2),
        "iqr_pct": round(iqr, 2),
        "envelope_pct": round(max(aa, iqr, FLOOR_PCT), 2),
    }


def summarize_exact(a, b):
    values = list(a) + list(b)
    distinct = sorted({repr(v) for v in values})
    return {
        "value": values[0] if len(distinct) == 1 else None,
        "deterministic": len(distinct) == 1,
        "values": distinct[:6],
    }


def summarize_row(metrics, reps_a, reps_b):
    out = {}
    for name, kind in metrics.items():
        a = [r[name] for r in reps_a if r.get(name) is not None]
        b = [r[name] for r in reps_b if r.get(name) is not None]
        if kind != "equal":
            # A timing metric must be a number; anything else is a row bug,
            # dropped here rather than crashing the whole baseline.
            a = [v for v in a if isinstance(v, (int, float)) and not isinstance(v, bool)]
            b = [v for v in b if isinstance(v, (int, float)) and not isinstance(v, bool)]
        if not a and not b:
            continue
        if kind == "equal":
            out[name] = dict(summarize_exact(a, b), kind=kind)
        else:
            out[name] = dict(summarize_perf(a, b), kind=kind)
    return out


def verdict_perf(kind, base, head_values, envelope_pct):
    if not head_values:
        return "NOT RUN", None
    head_median = statistics.median(head_values)
    scale = abs(base) if base else 1.0
    change = (head_median - base) / scale * 100
    worse = change > 0 if kind == "lower" else change < 0
    if kind == "lower":
        worse_reps = sum(1 for v in head_values if v > base)
    else:
        worse_reps = sum(1 for v in head_values if v < base)
    better_reps = len(head_values) - worse_reps
    if abs(change) <= envelope_pct:
        return "SAME", change
    if worse and worse_reps * 2 > len(head_values):
        return "REGRESSION", change
    if not worse and better_reps * 2 > len(head_values):
        return "IMPROVED", change
    # The median sits outside the envelope but the reps disagree: not a
    # failure, but it is said out loud rather than shown as SAME.
    return "WATCH", change


def verdict_exact(base_summary, head_values):
    if not head_values:
        return "NOT RUN"
    if not base_summary.get("deterministic"):
        return "SAME (nondeterministic here)"
    distinct = {repr(v) for v in head_values}
    if len(distinct) == 1 and head_values[0] == base_summary["value"]:
        return "SAME"
    return "CHANGED"


def sequential_decision(kind, base, head_values, envelope_pct, min_reps=3, max_reps=8, z=2.0):
    """Stop early once the head's evidence is clear.

    After each head rep (from min_reps on), take the median change from the
    base and its standard error (from the median absolute deviation). Stop
    with SAME when the whole band (change +- z SE) sits inside the envelope,
    and with REGRESSION or IMPROVED when it sits wholly beyond it. Otherwise
    take another rep, up to max_reps, then decide as verdict_perf does.
    Returns (verdict or None to continue, change %)."""
    n = len(head_values)
    if n < min_reps:
        return None, None
    scale = abs(base) if base else 1.0
    changes = [(v - base) / scale * 100 for v in head_values]
    change = statistics.median(changes)
    mad = statistics.median(abs(c - change) for c in changes) * 1.4826
    se = max(mad, 0.25) / (n ** 0.5) * 1.2533  # SE of a median under normal noise
    lo, hi = change - z * se, change + z * se
    worse_sign = 1 if kind == "lower" else -1
    if -envelope_pct <= lo and hi <= envelope_pct:
        return "SAME", change
    if worse_sign * lo > envelope_pct and worse_sign * hi > envelope_pct:
        return "REGRESSION", change
    if -worse_sign * lo > envelope_pct and -worse_sign * hi > envelope_pct:
        return "IMPROVED", change
    if n >= max_reps:
        return verdict_perf(kind, base, head_values, envelope_pct)
    return None, change


def drifted(control_values, base_summary):
    if not control_values:
        return True
    median = statistics.median(control_values)
    scale = abs(base_summary["median"]) if base_summary["median"] else 1.0
    return abs(median - base_summary["median"]) / scale * 100 > base_summary["envelope_pct"]
