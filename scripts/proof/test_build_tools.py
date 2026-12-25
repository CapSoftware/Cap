"""Tests for the prebuilt binary tools. Run: python3 -m unittest discover -s scripts/proof"""

import io
import json
import os
import subprocess
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import build_key  # noqa: E402
import fetch_binaries  # noqa: E402
import stage_binaries  # noqa: E402

INPUTS = ["Cargo.toml", "crates", "apps/desktop-gpui", "apps/web/public/backgrounds"]


def git(repo, *args):
    subprocess.run(["git", "-C", str(repo), *args], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def write(repo, rel, text):
    path = Path(repo) / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)


def commit(repo, message):
    git(repo, "add", "-A")
    git(repo, "-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-q", "-m", message)


class BuildKeyTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.repo = Path(self.tmp.name)
        git(self.repo, "init", "-q")
        write(self.repo, "Cargo.toml", "[workspace]\n")
        write(self.repo, "crates/a/src/lib.rs", "pub fn a() {}\n")
        write(self.repo, "apps/desktop-gpui/src/main.rs", "fn main() {}\n")
        write(self.repo, "apps/web/app/page.tsx", "export default 1\n")
        commit(self.repo, "one")

    def tearDown(self):
        self.tmp.cleanup()

    def key(self, rev="HEAD"):
        return build_key.inputs_key(self.repo, rev, INPUTS)[0]

    def test_changes_outside_the_inputs_keep_the_key(self):
        before = self.key()
        write(self.repo, "apps/web/app/page.tsx", "export default 2\n")
        write(self.repo, "docs/x.md", "x\n")
        commit(self.repo, "web only")
        self.assertEqual(before, self.key())

    def test_changes_inside_the_inputs_change_the_key(self):
        before = self.key()
        write(self.repo, "crates/a/src/lib.rs", "pub fn a() { }\n")
        commit(self.repo, "crate")
        self.assertNotEqual(before, self.key())

    def test_nested_input_paths_count(self):
        before = self.key()
        write(self.repo, "apps/web/public/backgrounds/clouds/a.webp", "img\n")
        commit(self.repo, "background")
        self.assertNotEqual(before, self.key())

    def test_key_does_not_depend_on_the_checkout(self):
        first = self.key()
        write(self.repo, "crates/a/src/lib.rs", "changed but not committed\n")
        self.assertEqual(first, self.key())

    def test_check_flags_reads_outside_the_inputs(self):
        write(self.repo, "apps/desktop-gpui/Cargo.toml", "[package]\nname='x'\n")
        write(self.repo, "apps/desktop-gpui/src/assets.rs",
              'const A: &[u8] = include_bytes!("../../web/public/backgrounds/a.webp");\n'
              'const B: &[u8] = include_bytes!("../../web/app/logo.png");\n')
        write(self.repo, "apps/web/public/backgrounds/a.webp", "img")
        write(self.repo, "apps/web/app/logo.png", "img")
        write(self.repo, "apps/desktop-gpui/src/fonts.rs", 'const F: &[u8] = include_bytes!("../../assets/missing.ttf");\n')
        write(self.repo, "crates/a/Cargo.toml", '[dependencies]\nz = { path = "../../../zed-cap/crates/z" }\n')
        write(self.repo, "scripts/diag.rs", "fn main() {}\n")
        write(self.repo, "apps/desktop-gpui/build.rs", '#[path = "../../scripts/diag.rs"]\nmod diag;\n')
        problems = build_key.check(self.repo, INPUTS)
        self.assertEqual(problems, [("apps/desktop-gpui/build.rs", "scripts/diag.rs"),
                                    ("apps/desktop-gpui/src/assets.rs", "apps/web/app/logo.png")])

    def test_shipped_inputs_list_is_well_formed(self):
        inputs = build_key.read_inputs()
        self.assertIn("crates", inputs)
        self.assertIn("apps/desktop-gpui", inputs)
        self.assertEqual(len(inputs), len(set(inputs)))
        for path in inputs:
            self.assertFalse(path.startswith("/") or ".." in path, path)


class StageAndVerifyTest(unittest.TestCase):
    def test_round_trip_and_tamper_detection(self):
        target = "x86_64-unknown-linux-gnu"
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp) / "repo"
            for name, source in stage_binaries.binary_sources(repo, target).items():
                source.parent.mkdir(parents=True, exist_ok=True)
                source.write_bytes(name.encode())
            write(repo, "target/native-deps/lib/libavcodec.so.61", "codec")
            out = Path(tmp) / "out"
            stage_binaries.main(["--target", target, "--key", "k", "--sha", "s" * 40, "--out", str(out), "--repo", str(repo)])
            manifest = json.loads((out / "manifest.json").read_text())
            self.assertEqual(sorted(manifest["files"]), ["bin/cap", "bin/cap-gpui", "bin/cap-muxer", "bin/libavcodec.so.61"])
            tree = Path(tmp) / "tree"
            with tarfile.open(out / "cap-bin.tar.gz") as tar:
                tar.extractall(tree)
            self.assertEqual(fetch_binaries.verify_tree(tree, manifest), [])
            (tree / "bin/cap").write_bytes(b"other")
            self.assertEqual(fetch_binaries.verify_tree(tree, manifest), ["hash mismatch bin/cap"])

    def test_absolute_links_become_relative_or_go(self):
        with tempfile.TemporaryDirectory() as tmp:
            src = Path(tmp) / "src.framework"
            (src / "Versions/A/Headers").mkdir(parents=True)
            dest = Path(tmp) / "dest.framework"
            (dest / "Versions/A/Headers").mkdir(parents=True)
            os.symlink(str(src / "Versions/A/Headers"), dest / "Headers")
            os.symlink("/somewhere/else/Thing", dest / "Thing")
            os.symlink("Versions/A", dest / "Current")
            outside = Path(tmp) / "native-deps" / "lib"
            outside.mkdir(parents=True)
            (outside / "libavcodec.dylib").write_text("codec")
            os.symlink(str(outside), dest / "Libraries")
            stage_binaries.relink_absolute(dest, src)
            self.assertEqual(os.readlink(dest / "Headers"), "Versions/A/Headers")
            self.assertFalse(os.path.lexists(dest / "Thing"))
            self.assertEqual(os.readlink(dest / "Current"), "Versions/A")
            # A link outside the framework is replaced by the real files.
            self.assertFalse((dest / "Libraries").is_symlink())
            self.assertEqual((dest / "Libraries" / "libavcodec.dylib").read_text(), "codec")

    def test_archive_entries_cannot_leave_the_folder(self):
        def link(name, target, hard=False):
            member = tarfile.TarInfo(name)
            member.type = tarfile.LNKTYPE if hard else tarfile.SYMTYPE
            member.linkname = target
            return member

        self.assertIsNone(fetch_binaries.unsafe_member(link("Frameworks/X.framework/Current", "Versions/A")))
        self.assertIsNone(fetch_binaries.unsafe_member(link("bin/Frameworks", "../Frameworks")))
        self.assertIsNotNone(fetch_binaries.unsafe_member(link("escape", "../../outside")))
        self.assertIsNotNone(fetch_binaries.unsafe_member(link("bin/abs", "/etc")))
        self.assertIsNotNone(fetch_binaries.unsafe_member(tarfile.TarInfo("../outside")))
        self.assertIsNotNone(fetch_binaries.unsafe_member(link("bin/x", "../../y", hard=True)))

    def test_link_chains_cannot_leave_the_folder(self):
        def link(name, target):
            member = tarfile.TarInfo(name)
            member.type = tarfile.SYMTYPE
            member.linkname = target
            return member

        chain = [link("sub/up", ".."), link("esc", "sub/up/.."), tarfile.TarInfo("esc/OUTSIDE")]
        self.assertIsNotNone(fetch_binaries.unsafe_members(chain))
        self.assertIsNotNone(fetch_binaries.unsafe_members([link("sub/up", ".."), link("esc", "a/../sub/up/..")]))
        hard = tarfile.TarInfo("h")
        hard.type = tarfile.LNKTYPE
        hard.linkname = "sub/up/../x"
        self.assertIsNotNone(fetch_binaries.unsafe_members([link("sub/up", ".."), hard]))
        hard_via = tarfile.TarInfo("h2")
        hard_via.type = tarfile.LNKTYPE
        hard_via.linkname = "d/x"
        self.assertIsNotNone(fetch_binaries.unsafe_members([link("d", "sub"), tarfile.TarInfo("sub/x"), hard_via]))
        self.assertIsNotNone(fetch_binaries.unsafe_members([link("loop", "loop/x")]))
        self.assertIsNotNone(fetch_binaries.unsafe_members([link("d", "."), tarfile.TarInfo("d/x")]))
        framework = [tarfile.TarInfo("Frameworks/X.framework/Versions/A/X"),
                     link("Frameworks/X.framework/Versions/Current", "A"),
                     link("Frameworks/X.framework/X", "Versions/Current/X"),
                     link("bin/Frameworks", "../Frameworks")]
        self.assertIsNone(fetch_binaries.unsafe_members(framework))

    def test_case_folded_link_cannot_leave_the_folder(self):
        def link(name, target):
            member = tarfile.TarInfo(name)
            member.type = tarfile.SYMTYPE
            member.linkname = target
            return member

        evil = [link("S", "."), link("s/s/t", "../../y"), tarfile.TarInfo("t/pwned")]
        self.assertIsNotNone(fetch_binaries.unsafe_members(evil))
        with tempfile.TemporaryDirectory() as tmp:
            archive = os.path.join(tmp, "a.tar")
            with tarfile.open(archive, "w") as tar:
                for member in evil:
                    tar.addfile(member, io.BytesIO(b"") if member.isfile() else None)
            dest = os.path.join(tmp, "dest")
            with tarfile.open(archive) as tar:
                fetch_binaries.extract_safely(tar, tar.getmembers(), os.path.join(dest, "a", "b", "tree"))
            self.assertFalse(os.path.exists(os.path.join(dest, "a", "y")))
            self.assertFalse(os.path.exists(os.path.join(dest, "y")))

    def test_repeated_names_cannot_swap_links(self):
        def link(name, target):
            member = tarfile.TarInfo(name)
            member.type = tarfile.SYMTYPE
            member.linkname = target
            return member

        evil = [link("a", "p/q/b/../../../PWNED.txt"), link("p/q/b", "../.."), tarfile.TarInfo("a"),
                link("a", "c"), link("p/q/b", "c")]
        self.assertIsNotNone(fetch_binaries.unsafe_members(evil))
        with tempfile.TemporaryDirectory() as tmp:
            archive = os.path.join(tmp, "a.tar")
            with tarfile.open(archive, "w") as tar:
                for member in evil:
                    tar.addfile(member, io.BytesIO(b"") if member.isfile() else None)
            tree = os.path.join(tmp, "run", "dest", "x", "tree")
            with tarfile.open(archive) as tar:
                self.assertIsNotNone(fetch_binaries.extract_safely(tar, tar.getmembers(), tree))
            self.assertFalse(os.path.exists(os.path.join(tmp, "run", "PWNED.txt")))

    def test_extract_safely_keeps_a_framework(self):
        def link(name, target):
            member = tarfile.TarInfo(name)
            member.type = tarfile.SYMTYPE
            member.linkname = target
            return member

        with tempfile.TemporaryDirectory() as tmp:
            archive = os.path.join(tmp, "a.tar")
            members = [tarfile.TarInfo("Frameworks/X.framework/Versions/A/X"),
                       link("Frameworks/X.framework/Versions/Current", "A"),
                       link("Frameworks/X.framework/X", "Versions/Current/X"),
                       link("bin/Frameworks", "../Frameworks")]
            with tarfile.open(archive, "w") as tar:
                for member in members:
                    tar.addfile(member, io.BytesIO(b"") if member.isfile() else None)
            tree = os.path.join(tmp, "tree")
            with tarfile.open(archive) as tar:
                self.assertIsNone(fetch_binaries.extract_safely(tar, tar.getmembers(), tree))
            self.assertTrue(os.path.exists(os.path.join(tree, "bin", "Frameworks", "X.framework", "X")))

    def test_only_this_repositorys_build_runs_count(self):
        build = fetch_binaries.BUILD_WORKFLOWS
        mine = {"id": 1, "repository_id": 7, "head_repository_id": 7}
        fork = {"id": 1, "repository_id": 7, "head_repository_id": 8}
        push = {"path": ".github/workflows/prebuilt-binaries.yml", "event": "push"}
        other = {"path": ".github/workflows/other.yml", "event": "push"}
        pr = {"path": ".github/workflows/prebuilt-binaries.yml@refs/pull/1/merge", "event": "pull_request"}
        self.assertTrue(fetch_binaries.run_trusted(mine, push, build))
        self.assertFalse(fetch_binaries.run_trusted(fork, push, build))
        self.assertFalse(fetch_binaries.run_trusted(mine, other, build))
        self.assertFalse(fetch_binaries.run_trusted(mine, {}, build))
        self.assertTrue(fetch_binaries.run_trusted(mine, pr, build))
        self.assertFalse(fetch_binaries.run_trusted(mine, pr, build, allow_pr=False))
        on_main = dict(push, head_branch="main")
        on_branch = dict(push, head_branch="proof-kit/x")
        self.assertTrue(fetch_binaries.run_trusted(mine, on_main, build, branches=("main",)))
        self.assertFalse(fetch_binaries.run_trusted(mine, on_branch, build, branches=("main",)))

    def test_a_copy_from_any_run_is_not_a_main_build(self):
        with tempfile.TemporaryDirectory() as tmp:
            self.assertFalse(fetch_binaries.built_on_main(tmp))
            Path(tmp, ".from-main").write_text("no\n")
            self.assertFalse(fetch_binaries.built_on_main(tmp))
            Path(tmp, ".from-main").write_text("yes\n")
            self.assertTrue(fetch_binaries.built_on_main(tmp))

    def test_a_commit_on_main_needs_a_main_build(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp)
            git(repo, "init", "-q", "-b", "main")

            def head():
                return subprocess.run(["git", "-C", str(repo), "rev-parse", "HEAD"], check=True,
                                      stdout=subprocess.PIPE, text=True).stdout.strip()
            write(repo, "a.txt", "1")
            commit(repo, "one")
            on_main = head()
            git(repo, "update-ref", "refs/remotes/origin/main", on_main)
            write(repo, "a.txt", "2")
            commit(repo, "two")
            self.assertTrue(fetch_binaries.is_main_commit(repo, on_main))
            self.assertFalse(fetch_binaries.is_main_commit(repo, head()))

    def test_missing_binary_fails_staging(self):
        with tempfile.TemporaryDirectory() as tmp:
            with self.assertRaises(SystemExit):
                stage_binaries.main(["--target", "x86_64-unknown-linux-gnu", "--key", "k", "--sha", "s",
                                     "--out", os.path.join(tmp, "out"), "--repo", tmp])



class AwaitKeysTest(unittest.TestCase):
    def test_ready_when_nothing_is_missing(self):
        self.assertEqual(fetch_binaries.await_step([], False, 2, False), ("ready", 0))

    def test_waits_while_a_build_runs(self):
        self.assertEqual(fetch_binaries.await_step(["a"], True, 2, False), ("wait", 0))

    def test_gives_up_after_three_idle_polls(self):
        idle, steps = 0, []
        for _ in range(3):
            step, idle = fetch_binaries.await_step(["a"], False, idle, False)
            steps.append(step)
        self.assertEqual(steps, ["wait", "wait", "idle"])

    def test_gives_up_at_the_deadline(self):
        self.assertEqual(fetch_binaries.await_step(["a"], True, 0, True)[0], "late")


if __name__ == "__main__":
    unittest.main()
