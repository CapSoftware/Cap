#!/usr/bin/env python3
"""Probe only (not for merge): make the screenshot shortcut session's close
wait CAP_GPUI_PROBE_SLOW_IDLE_CLOSE_SECS first, as a slow portal would
(the first close in the process only).

Usage: probe-slow-close.py <path to wayland_shortcuts.rs>
"""
import sys

path = sys.argv[1]
source = open(path).read()
anchor = "    let session_closed = match"
assert source.count(anchor) == 1, "anchor not found once"
delay = (
    "    static PROBE_SLOWED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);\n"
    "    if let Some(secs) = std::env::var(\"CAP_GPUI_PROBE_SLOW_IDLE_CLOSE_SECS\")\n"
    "        .ok()\n"
    "        .and_then(|value| value.parse::<u64>().ok())\n"
    "        .filter(|_| !PROBE_SLOWED.swap(true, std::sync::atomic::Ordering::SeqCst))\n"
    "    {\n"
    "        tracing::info!(secs, \"probe: slowing the screenshot session close\");\n"
    "        tokio::time::sleep(Duration::from_secs(secs)).await;\n"
    "    }\n"
)
open(path, "w").write(source.replace(anchor, delay + anchor))
print("slow close inserted")
