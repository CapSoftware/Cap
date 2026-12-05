"""Cross-OS check of the cap command's TLS key exchange, base vs head.

usage: python kexprobe.py <base cap binary> <head cap binary> <out.md>
Expects tlsspy.py next to this file, hosts entries pointing the test hosts at
127.0.0.1 and the spy running on 443 (see the workflow).
"""
import json
import os
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
SPY_LOG = os.path.join(HERE, "spy443.log")
base, head, out = sys.argv[1:4]
MITM = os.environ.get("MITM_PROXY", "")

CASES = [
    ("cap.so", "https://cap.so", {}),
    ("pq.cloudflareresearch.com", "https://pq.cloudflareresearch.com", {}),
    ("cdn.crabnebula.app (updater CDN)", "https://cdn.crabnebula.app", {}),
    ("legacy switch, cap.so", "https://cap.so", {"CAP_TLS_LEGACY": "1"}),
]
if MITM:
    CASES.append(("TLS-inspecting proxy, root in OS store", "https://cap.so", {"HTTPS_PROXY": MITM}))


def spy_lines():
    try:
        with open(SPY_LOG, encoding="utf-8") as f:
            return f.read().splitlines()
    except FileNotFoundError:
        return []


def run(binary, server, extra):
    env = dict(os.environ, CAP_AGENT_TOKEN="cap_cli_placeholder_for_tls_test", CAP_SERVER_URL=server, **extra)
    before = len(spy_lines())
    started = time.monotonic()
    proc = subprocess.run([binary, "auth", "status", "--json"], env=env, capture_output=True, text=True, timeout=90)
    ms = int((time.monotonic() - started) * 1000)
    time.sleep(0.5)
    wire = [line.split(" ", 1)[1] for line in spy_lines()[before:]]
    try:
        data = json.loads(proc.stdout)
        result = f"{data.get('verificationStatus')}: {data.get('hint')}"
    except json.JSONDecodeError:
        result = (proc.stdout + proc.stderr).strip()[:200]
    return result, ms, "; ".join(wire)


rows = ["| case | build | result | ms | wire |", "|---|---|---|---|---|"]
for name, server, extra in CASES:
    for label, binary in (("base", base), ("head", head)):
        result, ms, wire = run(binary, server, extra)
        rows.append(f"| {name} | {label} | {result} | {ms} | {wire} |")
text = "\n".join(rows) + "\n"
print(text)
with open(out, "w", encoding="utf-8") as f:
    f.write(text)
