#!/usr/bin/env python3
"""srcpoll.py <pid> <case dir> <micA index> <micB index>: every 0.25 s while <pid> lives, the
app's Pulse recording streams: streams.txt '<epoch ms> <all>', streams_src.txt
'<epoch ms> <all> <on micA> <on micB>'."""
import os, re, subprocess, sys, time

pid, case, a, b = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4]
with open(os.path.join(case, "streams.txt"), "w") as s1, open(os.path.join(case, "streams_src.txt"), "w") as s2:
    for _ in range(100000):
        try:
            os.kill(int(pid), 0)
        except OSError:
            break
        t = int(time.time() * 1000)
        out = subprocess.run(["pactl", "list", "source-outputs"], capture_output=True, text=True).stdout
        n = na = nb = 0
        for block in re.split(r"\n(?=Source Output #)", out):
            if f'application.process.id = "{pid}"' not in block:
                continue
            n += 1
            m = re.search(r"^\s*Source: (\d+)", block, re.M)
            src = m.group(1) if m else ""
            na += src == a
            nb += src == b
        s1.write(f"{t} {n}\n"); s1.flush()
        s2.write(f"{t} {n} {na} {nb}\n"); s2.flush()
        time.sleep(0.25)
