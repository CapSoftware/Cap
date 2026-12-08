"""tick.py <out.wav>: 90 s, 48 kHz stereo: a 1037 Hz sine at 0.3 with the first 100 ms of every second silent.
The silences are a clock in the sound (one per second of what was played), and 1037 Hz does not fit a whole
number of cycles into an audio batch, so a batch written twice breaks the sine."""
import math, struct, sys, wave

RATE = 48000
second = bytearray()
for i in range(RATE):
    v = 0 if i < RATE // 10 else int(0.3 * 32767 * math.sin(2 * math.pi * 1037 * i / RATE))
    second += struct.pack("<hh", v, v)
with wave.open(sys.argv[1], "wb") as w:
    w.setnchannels(2)
    w.setsampwidth(2)
    w.setframerate(RATE)
    for _ in range(90):
        w.writeframes(bytes(second))
