import glob, os, sys
sys.path.insert(0, os.path.dirname(__file__))
import retry
for dump in sorted(glob.glob(os.path.join(sys.argv[1], "*.dmp"))):
    stack = retry.dump_stack(dump)
    print(os.path.basename(dump), "frames", len(retry.stack_frames(stack)), "teardown", retry.exit_teardown_crash(stack))
    print("\n".join(line for line in stack.splitlines() if retry.FRAME.match(line.strip()))[:3000])
