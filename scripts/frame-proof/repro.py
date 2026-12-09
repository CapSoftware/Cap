import hashlib
import json
import os
import platform
import socket
import subprocess
import sys
from pathlib import Path

BASE = "54e7511f57dc3e858607556cf7299006403c737c"
HEAD = {
    "audio": "8a3289f3bef81682cf3fa4d2cfbbf8c08e41c267",
    "camera": "0367d9ab82b48ebf6e465f72b828a9b63216caad",
    "metal": "d53b4b37b10d58c0014479945267c8f0204c5dd3",
}
case = sys.argv[1]
host = socket.gethostname()
box = os.environ.get("BOX_ID") or os.environ["RUNNER_NAME"] + "-" + os.environ["GITHUB_RUN_ID"]
here = Path(__file__).resolve().parent


def output(*cmd):
    return subprocess.check_output(cmd, text=True).strip()


def sha256(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def guard(sha):
    assert host == socket.gethostname()
    assert output("git", "rev-parse", "HEAD") == sha
    assert not output("git", "status", "--porcelain")
    if platform.system() == "Linux":
        assert output("getent", "hosts", "cap.so").split()[0] == "127.0.0.1"


def instrument(arm):
    if case == "audio":
        if arm == "base":
            patch = subprocess.check_output(["git", "diff", "-U1", HEAD[case] + "^", HEAD[case], "--", "crates/editor/src/audio.rs"])
            subprocess.run(["git", "apply", "-"], input=patch, check=True)
        return "cap-editor", "audio::tests::audio_resampler_failure_evicts_a_partially_rendered_cache_entry", "Output changed"
    if case == "camera":
        for crate, module in [("camera-windows", "lib"), ("camera", "windows"), ("camera-ffmpeg", "windows")]:
            with Path(f"crates/{crate}/src/{module}.rs").open("a") as f:
                f.write("\n" + (here / f"{crate}.rs").read_text())
        return "cap-camera-ffmpeg", "windows::camera_allocation_recovery", "panics=2"
    src = Path("crates/editor/src/editor.rs")
    test = (here / "metal.rs").read_text()
    if arm == "base":
        editor = src.read_text()
        fallback = editor[editor.index("let mut layers = match layers_rx.await {"):editor.index("struct PendingFrame {")]
        start = test.index("let (fresh, ready) = ")
        end = test.index('println!("recovered.')
        test = test[:start] + """
        let layers_rx = finish_renderer_layers_creation(failure).await;
        let render_constants = first.clone();
        let fresh = first.clone();
        println!("baseline inline fallback against original device");
        """ + fallback + test[end:]
    with src.open("a") as f:
        f.write("\n" + test)
    return "cap-editor", "editor::metal_probe::rerender_frame_after_recovery", "baseline inline fallback against original device"


def run(arm, sha):
    subprocess.run(["git", "checkout", "--detach", "-q", sha], check=True)
    guard(sha)
    crate, name, expected = instrument(arm)
    overlay = subprocess.check_output(["git", "diff", "--binary"])
    files = output("git", "diff", "--name-only").splitlines()
    assert all(f.startswith("crates/") and f.endswith(".rs") for f in files)
    try:
        cmd = ["cargo", "test", "--locked", "-p", crate, "--lib", "--no-run", "--message-format=json-render-diagnostics"]
        proc = subprocess.run(cmd, stdout=subprocess.PIPE, text=True, check=True)
        (binary,) = [Path(item["executable"]) for item in map(json.loads, proc.stdout.splitlines()) if item.get("executable") and item.get("profile", {}).get("test")]
    finally:
        if files:
            subprocess.run(["git", "restore", "--worktree", "--", *files], check=True)
    signature = sha256(binary)
    for rep in range(1, 4):
        guard(sha)
        assert sha256(binary) == signature
        print(f"ROW case={case} arm={arm} rep={rep} host={host} box={box} os={platform.platform()} HEAD={sha} status=clean binary_sha256={signature} test_overlay_sha256={hashlib.sha256(overlay).hexdigest()} overlay_files={files}", flush=True)
        result = subprocess.run([binary, "--exact", name, "--nocapture"], cwd=here, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace", timeout=90)
        print(result.stdout, flush=True)
        if arm == "base":
            if case == "metal":
                assert "Uniform Buffer" in result.stdout and "label is invalid" in result.stdout
            assert result.returncode != 0 and expected in result.stdout and "1 failed" in result.stdout
        else:
            assert result.returncode == 0 and "1 passed" in result.stdout
        print(f"VERIFIED {case} {arm} rep={rep} result={result.returncode}", flush=True)


assert not output("git", "status", "--porcelain")
run("base", BASE)
run("head", HEAD[case])
