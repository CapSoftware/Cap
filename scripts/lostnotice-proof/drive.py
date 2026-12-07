"""Real-app stills of the screenshot editor's notice for a capture whose project
could not be read, on Windows and Linux (hosted). Opens the editor on a capture
through CAP_GPUI_AUTO_SCREENSHOT_EDITOR, takes a still, reads it with tesseract
and writes RESULTS.json. Probe only, not shipped."""

import json
import os
import shutil
import subprocess
import sys
import time

from PIL import Image, ImageDraw, ImageFont, ImageGrab

import pytesseract

WIN = sys.platform == "win32"
APP = os.path.abspath(sys.argv[1])
OUT = os.path.abspath(sys.argv[2])
HERE = os.path.dirname(os.path.abspath(__file__))
os.makedirs(OUT, exist_ok=True)
LOG = open(os.path.join(OUT, "driver.log"), "a", encoding="utf-8")
RESULTS = []

if WIN:
    import ctypes
    import winreg

    ctypes.windll.shcore.SetProcessDpiAwareness(2)
    for exe in (r"C:\Program Files\Tesseract-OCR\tesseract.exe",):
        if os.path.exists(exe):
            pytesseract.pytesseract.tesseract_cmd = exe


def log(*parts):
    line = " ".join(str(p) for p in parts)
    print(line, flush=True)
    LOG.write(line + "\n")
    LOG.flush()


def grab():
    if WIN:
        return ImageGrab.grab(all_screens=True).convert("RGB")
    path = os.path.join(OUT, "_grab.png")
    subprocess.run(["import", "-window", "root", path], check=True)
    return Image.open(path).convert("RGB")


def capture(bundle):
    """A capture bundle: an image with a few lines of text, its project and its meta."""
    os.makedirs(bundle, exist_ok=True)
    image = Image.new("RGB", (1600, 900), "white")
    draw = ImageDraw.Draw(image)
    try:
        font = ImageFont.load_default(size=44)
    except TypeError:
        font = ImageFont.load_default()
    for i, line in enumerate(["The quick brown fox jumps over the lazy dog",
                              "jordan.miller@example.com +1 415 555 0142",
                              "Invoice total 12,480.55 due Friday"]):
        draw.text((80, 120 + i * 120), line, fill="black", font=font)
    image.save(os.path.join(bundle, "original.png"))
    shutil.copy(os.path.join(HERE, "project-config.json"), os.path.join(bundle, "project-config.json"))
    meta = {"platform": "Windows" if WIN else "Linux", "pretty_name": "Shot", "sharing": None,
            "display": {"path": "original.png", "fps": 0, "start_time": 0.0}}
    with open(os.path.join(bundle, "recording-meta.json"), "w") as f:
        json.dump(meta, f)


def profile(name):
    path = os.path.join(OUT, "profiles", name)
    shutil.rmtree(path, ignore_errors=True)
    os.makedirs(os.path.join(path, "recordings"))
    store = {"general_settings": {"hasCompletedOnboarding": True, "hasCompletedStartup": True,
                                  "enableNotifications": False, "enableTelemetry": False}}
    with open(os.path.join(path, "store"), "w") as f:
        json.dump(store, f)
    return path


def kill_all():
    if WIN:
        subprocess.run(["taskkill", "/F", "/IM", "cap-gpui.exe"], capture_output=True)
    else:
        subprocess.run(["pkill", "-x", "cap-gpui"], capture_output=True)
    time.sleep(2)


def run(name, prof, bundle, locale, expect, needles):
    env = dict(os.environ)
    env.update({
        "CAP_GPUI_APP_DATA_DIR": prof,
        "CAP_GPUI_RECORDINGS_DIR": os.path.join(prof, "recordings"),
        "CAP_GPUI_AUTO_NO_MIC": "1",
        "CAP_GPUI_MUTE_AUDIO": "1",
        "CAP_GPUI_AUTO_SCREENSHOT_EDITOR": bundle,
        "CAP_GPUI_LOCALE": locale,
        "RUST_LOG": "info",
    })
    out = open(os.path.join(OUT, f"{name}.app.log"), "w", encoding="utf-8")
    proc = subprocess.Popen([APP], env=env, stdout=out, stderr=subprocess.STDOUT)
    time.sleep(14)
    image = grab()
    image.save(os.path.join(OUT, f"{name}.png"))
    text = pytesseract.image_to_string(image)
    flat = " ".join(text.split()).lower()
    found = any(needle in flat for needle in needles)
    ok = found == expect
    RESULTS.append({"case": name, "expect_notice": expect, "found": found, "ok": ok})
    log(name, "expect", expect, "found", found, "OK" if ok else "FAIL")
    with open(os.path.join(OUT, f"{name}.ocr.txt"), "w", encoding="utf-8") as f:
        f.write(text)
    proc.kill()
    kill_all()


EN = ["couldn't read this capture", "couldnt read this capture", "redactions aren't shown",
      "add them again before sharing"]
DE = ["bearbeitungen dieses", "nicht lesen", "vor dem teilen"]

kill_all()
prof = profile("normal")
normal = os.path.join(prof, "screenshots", "normal.cap")
capture(normal)
run("1-normal-en", prof, normal, "en", False, EN)

prof = profile("lost")
lost = os.path.join(prof, "screenshots", "lost.cap")
capture(lost)
with open(os.path.join(lost, "project-config.json"), "w") as f:
    f.write("{ not json")
run("2-lost-en", prof, lost, "en", True, EN)
run("3-lost-again-en", prof, lost, "en", True, EN)
run("4-lost-de", prof, lost, "de", True, DE)

if WIN:
    key = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"
    with winreg.CreateKey(winreg.HKEY_CURRENT_USER, key) as k:
        try:
            was = winreg.QueryValueEx(k, "AppsUseLightTheme")[0]
        except OSError:
            was = None
        winreg.SetValueEx(k, "AppsUseLightTheme", 0, winreg.REG_DWORD, 0)
    try:
        run("5-lost-dark-en", prof, lost, "en", True, EN)
    finally:
        with winreg.CreateKey(winreg.HKEY_CURRENT_USER, key) as k:
            if was is None:
                winreg.DeleteValue(k, "AppsUseLightTheme")
            else:
                winreg.SetValueEx(k, "AppsUseLightTheme", 0, winreg.REG_DWORD, was)

with open(os.path.join(OUT, "RESULTS.json"), "w") as f:
    json.dump(RESULTS, f, indent=2)
log("ALL PASS" if all(r["ok"] for r in RESULTS) else "SOME FAILED")
sys.exit(0 if all(r["ok"] for r in RESULTS) else 1)
