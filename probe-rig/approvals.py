#!/usr/bin/env python3
"""approvals.py <binary...>: pre-approve macOS 15's "bypass the private window picker" screen-capture
prompt for these binaries (the same entries the test Macs carried), so the prompt never sits over the
region being captured."""
import datetime
import os
import plistlib
import subprocess
import sys

path = os.path.expanduser("~/Library/Group Containers/group.com.apple.replayd/ScreenCaptureApprovals.plist")
os.makedirs(os.path.dirname(path), exist_ok=True)
approvals = plistlib.load(open(path, "rb")) if os.path.exists(path) else {}
now = datetime.datetime.now(datetime.timezone.utc).replace(tzinfo=None)
far = now + datetime.timedelta(days=3650)
for client in sys.argv[1:]:
    entry = approvals.get(client, {})
    entry.update({
        "kScreenCaptureAlertableUsageCount": 1,
        "kScreenCaptureApprovalLastAlerted": now,
        "kScreenCaptureApprovalLastUsed": now,
        "kScreenCapturePrivacyHintDate": far,
        "kScreenCapturePrivacyHintPolicy": 315360000,
    })
    approvals[client] = entry
plistlib.dump(approvals, open(path, "wb"))
subprocess.run(["killall", "replayd"], capture_output=True)
print("approved", len(approvals), "clients")
