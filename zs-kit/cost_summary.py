import re
import sys

rows = {"base": {"build": [], "sample": []}, "head": {"build": [], "sample": []}}
pattern = re.compile(
    r"^AB (base|head) \d+ COST .*build_ns_per_step mean=([\d.]+) .*sample_ns_per_frame mean=([\d.]+)"
)
for line in open(sys.argv[1]):
    match = pattern.match(line)
    if match:
        rows[match.group(1)]["build"].append(float(match.group(2)))
        rows[match.group(1)]["sample"].append(float(match.group(3)))


def stats(values):
    ordered = sorted(values)
    mean = sum(ordered) / len(ordered)
    p95 = ordered[min(len(ordered) - 1, round(0.95 * (len(ordered) - 1)))]
    return mean, ordered[len(ordered) // 2], p95


for row, unit in (("build", "ns per 8 ms step"), ("sample", "ns per frame")):
    base, head = rows["base"][row], rows["head"][row]
    if not base or not head:
        print(f"COST-SUMMARY {row}: missing runs base={len(base)} head={len(head)}")
        sys.exit(1)
    (base_mean, base_median, base_p95), (head_mean, head_median, head_p95) = stats(base), stats(head)
    print(
        f"COST-SUMMARY {row} ({unit}) runs={len(base)}+{len(head)} "
        f"base mean={base_mean:.3f} median={base_median:.3f} p95={base_p95:.3f} | "
        f"head mean={head_mean:.3f} median={head_median:.3f} p95={head_p95:.3f} | "
        f"mean {100 * (head_mean / base_mean - 1):+.2f}% median {100 * (head_median / base_median - 1):+.2f}% "
        f"p95 {100 * (head_p95 / base_p95 - 1):+.2f}%"
    )
