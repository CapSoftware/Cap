# mkstore.py <head|base> <out store> <export dir> [server url]
# Fresh store for one scenario. Test shortcuts (none of these four has a default binding at 3aac13f585):
#   cmd+alt+1 screenshotArea, cmd+alt+2 startStudioRecording, cmd+alt+3 startInstantRecording,
#   cmd+alt+4 stopRecording. Onboarding done, countdown 0, no mic confirm, notifications off.
# With a server url: a test sign-in against that (localhost mock) server, for Instant only.
import json
import sys

kind, out, export = sys.argv[1:4]
server = sys.argv[4] if len(sys.argv) > 4 else None


def hk(code):
    return {"code": code, "meta": True, "ctrl": False, "alt": True, "shift": False}


s = {
    "general_settings": {
        "hasCompletedStartup": True,
        "hasCompletedOnboarding": True,
        "enableNotifications": False,
        "enableTelemetry": False,
        "recordingCountdown": 0,
        "theme": "light",
    },
    "recording_start_safety": {"confirmBeforeRecordingWithoutMicrophone": False},
    "hotkeys": {"hotkeys": {
        "screenshotArea": hk("Digit1"),
        "startStudioRecording": hk("Digit2"),
        "startInstantRecording": hk("Digit3"),
        "stopRecording": hk("Digit4"),
    }},
    "gpui_area_selection": {"snapToRatio": False},
}
if kind == "head":
    s["screenshotCapture"] = {"defaultsSeeded": True, "freezeScreen": True, "showMagnifier": True,
                              "crosshairMode": "disabled"}
    s["screenshot_after_capture"] = {"showCard": True, "copy": False, "save": True, "upload": False,
                                     "openEditor": False, "pin": False}
    s["screenshot_output"] = {"migrated": True, "playSounds": False, "exportPath": export}
    s["scrolling_capture"] = {"guideShown": True}
else:
    s["general_settings"]["postScreenshotBehaviour"] = "save"
if server:
    s["general_settings"]["serverUrl"] = server
    s["auth"] = {
        "secret": {"api_key": "probe-local-key"},
        "user_id": "probe-user",
        "plan": {"upgraded": True, "manual": True},
        "organizations": [],
    }
json.dump(s, open(out, "w"), indent=1)
