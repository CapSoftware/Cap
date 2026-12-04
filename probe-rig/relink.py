#!/usr/bin/env python3
"""relink.py <Frameworks dir>: the CI artifact's framework symlinks point at the build machine's
target/native-deps/...; point each one at the same file inside this Frameworks dir, relatively."""
import os
import sys

root = os.path.abspath(sys.argv[1])
fixed = 0
for here, dirs, files in os.walk(root):
    for name in dirs + files:
        path = os.path.join(here, name)
        if not os.path.islink(path):
            continue
        target = os.readlink(path)
        if target.startswith("/") and "/native-deps/" in target:
            inside = os.path.join(root, target.split("/native-deps/", 1)[1])
            os.remove(path)
            os.symlink(os.path.relpath(inside, os.path.dirname(path)), path)
            fixed += 1
print(f"relinked {fixed} symlinks under {root}")
