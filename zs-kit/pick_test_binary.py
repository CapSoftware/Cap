import json
import sys

picked = ""
for line in open(sys.argv[1]):
    try:
        message = json.loads(line)
    except ValueError:
        continue
    if (
        message.get("reason") == "compiler-artifact"
        and message.get("executable")
        and message["target"]["name"] == "cap_rendering"
    ):
        picked = message["executable"]
print(picked)
