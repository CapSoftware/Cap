"""levels.py <row dir> <ffmpeg>: the note's own microphone track, one RMS figure per second (dBFS)."""
import glob, math, os, struct, subprocess, sys

R, FF = sys.argv[1], sys.argv[2]
tracks = glob.glob(os.path.join(R, "data", "documents", "*", "audio", "you.ogg"))
if not tracks:
    print("  track: none")
    sys.exit(0)
pcm = subprocess.run([FF, "-v", "error", "-i", tracks[0], "-ac", "1", "-ar", "16000", "-f", "f32le", "-"],
                     capture_output=True).stdout
x = struct.unpack(f"<{len(pcm) // 4}f", pcm)
out = []
for s in range(len(x) // 16000):
    f = x[s * 16000:(s + 1) * 16000]
    r = math.sqrt(sum(v * v for v in f) / len(f))
    out.append(f"{20 * math.log10(max(r, 1e-9)):.0f}")
print(f"  track per second ({len(x) / 16000:.1f} s): " + " ".join(out))
