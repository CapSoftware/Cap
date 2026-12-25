import { execFileSync } from "node:child_process";
import { normalizeEditRanges, renderEditedVideo } from "./lib/media-edit";
import { probeVideoFile } from "./lib/media-probe";
import {
	composeEditSpecs,
	normalizeKeepRanges,
	subtractRanges,
} from "./timeline";

const inputPath = "/tmp/clip.mp4";
execFileSync("ffmpeg", [
	"-v",
	"error",
	"-f",
	"lavfi",
	"-i",
	"color=blue:s=320x180:r=60:d=10",
	"-vf",
	"drawbox=color=red:t=fill:enable='between(n,420,422)'",
	"-c:v",
	"libx264",
	"-g",
	"120",
	inputPath,
]);
const metadata = await probeVideoFile(inputPath);
const first = { start: 0, end: 2 };
const full = [{ start: 0, end: 10 }];
const short = { start: 7, end: 7.05 };
const previous = normalizeKeepRanges([first, { start: 7, end: 10 }], 10);
const composed = composeEditSpecs(
	previous,
	normalizeKeepRanges([{ start: 0, end: 2.05 }], 5),
);
const cases = {
	keep: [first, short],
	compose: composed.keepRanges,
	remove: subtractRanges(full, [short], 10),
	normal: subtractRanges(full, [{ start: 7, end: 8 }], 10),
};
for (const [name, keepRanges] of Object.entries(cases)) {
	const rendered = await renderEditedVideo({ inputPath, metadata, keepRanges });
	try {
		const pixels = execFileSync("ffmpeg", [
			"-v",
			"error",
			"-i",
			rendered.path,
			"-vf",
			"scale=1:1",
			"-fps_mode",
			"passthrough",
			"-pix_fmt",
			"rgb24",
			"-f",
			"rawvideo",
			"-",
		]);
		const red = [];
		for (let i = 0; i < pixels.length; i += 3)
			if (pixels[i] > pixels[i + 2]) red.push(i / 3);
		console.log(
			"RESULT",
			name,
			JSON.stringify({
				fps: metadata.fps,
				keepRanges,
				media: normalizeEditRanges(keepRanges, 10),
				frames: pixels.length / 3,
				red,
			}),
		);
	} finally {
		await rendered.cleanup();
	}
}
