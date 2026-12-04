# mkstore.py <variant base|all> <out> [scenario] [section.key=json ...]
# Writes a scratch Tauri store for one harness run. Both variants get the same test shortcuts
# (cmd+alt+digit), onboarding done, notifications off. The scenario sets what happens after a
# capture so base and combined do the same work:
#   copy   (default) base: postScreenshotBehaviour=copy      all: card + copy, no save
#   save             base: postScreenshotBehaviour=save      all: card + save to exportPath
#   copysave         base: copy                               all: card + copy + save
#   editor           base: openEditor                         all: openEditor only
#   bare             base: save                               all: nothing but the bundle (no card)
import json
import sys


def hk(code):
    return {"code": code, "meta": True, "ctrl": False, "alt": True, "shift": False}


variant, out = sys.argv[1], sys.argv[2]
rest = sys.argv[3:]
scenario = "copy"
if rest and "=" not in rest[0]:
    scenario, rest = rest[0], rest[1:]

s = {
    "general_settings": {
        "hasCompletedStartup": True,
        "hasCompletedOnboarding": True,
        "enableNotifications": False,
        "theme": "light",
    },
    # Both variants: the area picker's aspect-ratio snap off, so a drag ends at the asked size (it pulled
    # 903x453 to 906x453, 2:1, and read as a wrong size). Same setting key in base and combined.
    "gpui_area_selection": {"snapToRatio": False},
}
if variant == "base":
    s["general_settings"]["postScreenshotBehaviour"] = {
        "copy": "copy", "save": "save", "copysave": "copy", "editor": "openEditor", "bare": "save",
    }[scenario]
    s["hotkeys"] = {"hotkeys": {
        "screenshotArea": hk("Digit1"), "screenshotWindow": hk("Digit2"), "screenshotDisplay": hk("Digit3"),
    }}
else:
    after = {"showCard": True, "copy": False, "save": False, "upload": False, "openEditor": False, "pin": False}
    if scenario in ("copy", "copysave"):
        after["copy"] = True
    if scenario in ("save", "copysave"):
        after["save"] = True
    if scenario == "editor":
        after["showCard"] = False
        after["openEditor"] = True
    if scenario == "bare":
        after["showCard"] = False
    s["screenshotCapture"] = {"defaultsSeeded": True, "freezeScreen": True, "showMagnifier": True,
                              "crosshairMode": "disabled"}
    s["screenshot_after_capture"] = after
    s["screenshot_output"] = {"migrated": True, "playSounds": False}
    s["scrolling_capture"] = {"guideShown": True}
    s["hotkeys"] = {"hotkeys": {
        "screenshotArea": hk("Digit1"), "screenshotWindow": hk("Digit2"), "screenshotDisplay": hk("Digit3"),
        "screenshotAllInOne": hk("Digit4"), "screenshotPreviousArea": hk("Digit5"),
        "screenshotSelfTimer": hk("Digit6"), "screenshotScrolling": hk("Digit7"), "screenshotText": hk("Digit8"),
        "toggleDesktopIcons": hk("Digit9"), "openCaptureHistory": hk("Digit0"), "pinLastScreenshot": hk("KeyP"),
    }}

for kv in rest:
    k, v = kv.split("=", 1)
    sec, key = k.split(".", 1)
    s.setdefault(sec, {})[key] = json.loads(v)
json.dump(s, open(out, "w"), indent=1)
