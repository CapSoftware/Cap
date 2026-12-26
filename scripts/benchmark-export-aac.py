"""Compare MP4 export AAC encoders on identical 48 kHz stereo PCM.

Example: python scripts/benchmark-export-aac.py mix.wav --candidate newer/ffmpeg
         --options -c:a aac -b:a 320k -aac_coder nmr
"""

import argparse
import array
import json
import math
import pathlib
import re
import statistics
import subprocess
import sys
import tempfile


def run(binary, *args):
	result = subprocess.run(
		[binary, "-hide_banner", "-nostdin", "-nostats", "-y", *args],
		capture_output=True,
	)
	if result.returncode:
		raise RuntimeError(result.stderr.decode(errors="replace"))
	return result


def samples(path):
	data = array.array("f")
	with path.open("rb") as stream:
		data.fromfile(stream, path.stat().st_size // 4)
	if sys.byteorder != "little":
		data.byteswap()
	return data


def compare(reference, decoded):
	if not reference or not decoded:
		raise ValueError("Expected non-empty audio")
	power = math.fsum(x * x for x in reference)
	error = math.fsum((x - y) ** 2 for x, y in zip(reference, decoded))
	if len(decoded) < len(reference):
		error += math.fsum(x * x for x in reference[len(decoded):])
	return {
		"decoded_minus_input_frames": (len(decoded) - len(reference)) // 2,
		"snr_db": round(10 * math.log10(power / error), 3) if power and error else None,
	}


def benchmark(args, source, directory):
	pcm = directory / "source.f32"
	decoded = directory / "decoded.f32"
	raw = ["-f", "f32le", "-ar", "48000", "-ac", "2"]
	run(args.ffmpeg, "-i", source, "-t", str(args.seconds), "-map", "0:a:0", *raw, pcm)
	reference = samples(pcm)
	cases = [
		("baseline", args.ffmpeg, ["-c:a", "aac", "-b:a", "320k"]),
		("candidate", args.candidate or args.ffmpeg, args.options),
	]
	times = {label: [] for label, _, _ in cases}
	for index in range(args.runs):
		for label, binary, options in (cases if index % 2 == 0 else reversed(cases)):
			output = directory / f"{label}.m4a"
			result = run(binary, "-benchmark", *raw, "-i", pcm, *options, output)
			match = re.search(rb"utime=([\d.]+)s\s+stime=([\d.]+)s", result.stderr)
			if not match:
				raise ValueError(f"Missing FFmpeg CPU timing for {label}")
			times[label].append(sum(map(float, match.groups())))
	for label, binary, options in cases:
		output = directory / f"{label}.m4a"
		run(args.ffmpeg, "-i", output, "-map", "0:a:0", *raw, decoded)
		yield {
			"source": str(source),
			"case": label,
			"ffmpeg": run(binary, "-version").stdout.decode().splitlines()[0],
			"options": options,
			"input_frames": len(reference) // 2,
			"runs": args.runs,
			"median_cpu_seconds": round(statistics.median(times[label]), 4),
			"container_bytes": output.stat().st_size,
			**compare(reference, samples(decoded)),
		}


def main():
	parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
	parser.add_argument("inputs", nargs="+", type=pathlib.Path)
	parser.add_argument("--ffmpeg", default="ffmpeg")
	parser.add_argument("--candidate", help="Optional alternate FFmpeg binary")
	parser.add_argument("--runs", type=int, default=3)
	parser.add_argument("--seconds", type=int, default=60, help="Maximum input duration per clip (default 60)")
	parser.add_argument("--options", nargs=argparse.REMAINDER, help="Candidate encoder arguments, supplied last")
	args = parser.parse_args()
	if args.runs < 1 or args.seconds < 1:
		parser.error("--runs and --seconds must be positive")
	if not args.options:
		parser.error("Supply --options last, e.g. --options -c:a aac -b:a 320k -aac_ms 0")
	with tempfile.TemporaryDirectory() as directory:
		for source in args.inputs:
			for result in benchmark(args, source, pathlib.Path(directory)):
				print(json.dumps(result), flush=True)


if __name__ == "__main__":
	main()
