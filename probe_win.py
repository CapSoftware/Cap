"""probe_win.py <wav>: lists audio devices, then for each cable "Speakers" output plays speech into it
alone and records 3 s from every "CABLE Output" capture: each capture should hear only its own."""
import subprocess, sys, time
import numpy as np
import sounddevice as sd

wav = sys.argv[1]
print(sd.query_hostapis())
print(sd.query_devices())
apis = sd.query_hostapis()
wasapi = next(i for i, a in enumerate(apis) if "WASAPI" in a["name"])
devs = sd.query_devices()
outs = [d["name"] for d in devs if d["hostapi"] == wasapi and d["max_output_channels"] > 0 and d["name"].startswith("Speakers (") and "VB-Audio Virtual Cable" in d["name"]]
ins = [(i, d) for i, d in enumerate(devs) if d["hostapi"] == wasapi and d["max_input_channels"] > 0 and d["name"].startswith("CABLE Output")]
print("outs", outs, "ins", [d["name"] for _, d in ins])
for o in outs + ["(none)"]:
    p = None
    if o != "(none)":
        p = subprocess.Popen([sys.executable, __file__.replace("probe_win.py", "play.py"), wav, o])
        time.sleep(3)
    for i, d in ins:
        rec = sd.rec(int(3 * 48000), samplerate=48000, channels=1, device=i, dtype="float32",
                     extra_settings=sd.WasapiSettings(auto_convert=True))
        sd.wait()
        rms = float(np.sqrt(np.mean(rec ** 2)) + 1e-12)
        print(f"play->{o!r} record {d['name']!r}: rms {20 * np.log10(rms):.1f} dBFS")
    if p:
        p.kill()
        p.wait()
