"""standin.py: stands in for a rig script when g070.cmd's control flow is walked on a hosted runner.
Appends "<script name> <arguments>" to the file named by STUB_LOG and exits 0, or 1 when the script's name is
the one named by STUB_FAIL. Runs nothing else."""
import os, sys

name = os.path.splitext(os.path.basename(sys.argv[0]))[0]
with open(os.environ.get("STUB_LOG", r"C:\rig\out\calls.txt"), "a", encoding="utf-8") as f:
    f.write(name + " " + " ".join(sys.argv[1:]) + "\n")
sys.exit(1 if os.environ.get("STUB_FAIL") == name else 0)
