"""play.py <wav> <output device>...: loops a mono 48 kHz wav into each named WASAPI output at
once (Windows; the virtual cables' "CABLE Input ..." ends), until killed. Prints the start."""
import sys, time, wave
import numpy as np
import sounddevice as sd

wav, targets = sys.argv[1], sys.argv[2:]
with wave.open(wav) as w:
    rate = w.getframerate()
    data = np.frombuffer(w.readframes(w.getnframes()), dtype="<i2").astype(np.float32) / 32768


def wasapi_device(name, output=True):
    apis = sd.query_hostapis()
    wasapi = next(i for i, a in enumerate(apis) if "WASAPI" in a["name"])
    key = "max_output_channels" if output else "max_input_channels"
    for i, d in enumerate(sd.query_devices()):
        if d["hostapi"] == wasapi and d[key] > 0 and d["name"] == name:
            return i, d
    raise SystemExit(f"no WASAPI device {name!r}")


streams = []
for name in targets:
    idx, dev = wasapi_device(name)
    ch = dev["max_output_channels"]
    pos = [0]

    def cb(out, frames, t, status, pos=pos, ch=ch):
        n = len(data)
        i = pos[0]
        chunk = np.take(data, np.arange(i, i + frames) % n)
        pos[0] = (i + frames) % n
        out[:] = np.repeat(chunk[:, None], ch, axis=1)

    s = sd.OutputStream(device=idx, samplerate=rate, channels=ch, dtype="float32", callback=cb,
                        extra_settings=sd.WasapiSettings(auto_convert=True))
    streams.append(s)
for s in streams:
    s.start()
print(f"players {int(time.time() * 1000)} {targets}", flush=True)
while True:
    time.sleep(1)
