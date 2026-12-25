import { execFileSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";

// Test films in which the visible part is blue with a 997 Hz tone and the
// trimmed part is red with a 1739 Hz tone.
export const VISIBLE = { colour: "blue", tone: 997 };
export const TRIMMED = { colour: "red", tone: 1739 };

export interface Part {
	seconds: number;
	kind: typeof VISIBLE;
}

export function ffmpeg(args: string[]): Buffer {
	return execFileSync("ffmpeg", ["-nostdin", "-v", "error", ...args], {
		maxBuffer: 256 * 1024 * 1024,
	});
}

export function writeFilm(
	path: string,
	parts: Part[],
	outputArgs: string[] = [],
): void {
	const count = parts.length;
	ffmpeg([
		...parts.flatMap(({ seconds, kind }) => [
			"-f",
			"lavfi",
			"-i",
			`color=c=${kind.colour}:s=320x180:r=30:d=${seconds}`,
		]),
		...parts.flatMap(({ seconds, kind }) => [
			"-f",
			"lavfi",
			"-i",
			`sine=frequency=${kind.tone}:sample_rate=48000:duration=${seconds}`,
		]),
		"-filter_complex",
		`${parts.map((_, index) => `[${index}:v]`).join("")}concat=n=${count}:v=1:a=0[v];${parts
			.map((_, index) => `[${count + index}:a]`)
			.join("")}concat=n=${count}:v=0:a=1[a]`,
		"-map",
		"[v]",
		"-map",
		"[a]",
		"-c:v",
		"libx264",
		"-pix_fmt",
		"yuv420p",
		"-g",
		"600",
		"-c:a",
		"aac",
		"-ac",
		"2",
		"-b:a",
		"128k",
		...outputArgs,
		"-y",
		path,
	]);
}

interface Box {
	type: string;
	body: Buffer;
}

function boxesIn(data: Buffer): Box[] {
	const boxes: Box[] = [];
	for (let at = 0; at + 8 <= data.length; ) {
		const size = data.readUInt32BE(at);
		boxes.push({
			type: data.toString("latin1", at + 4, at + 8),
			body: data.subarray(at + 8, at + size),
		});
		at += size;
	}
	return boxes;
}

function writeBox({ type, body }: Box): Buffer {
	const head = Buffer.alloc(8);
	head.writeUInt32BE(body.length + 8);
	head.write(type, 4, "latin1");
	return Buffer.concat([head, body]);
}

function child(data: Buffer, type: string): Buffer {
	const found = boxesIn(data).find((box) => box.type === type);
	if (!found) throw new Error(`no ${type} box`);
	return found.body;
}

function withLength(body: Buffer, at: number, length: number): Buffer {
	const copy = Buffer.from(body);
	copy.writeUInt32BE(Math.round(length), at);
	return copy;
}

// Trims a film the way phones and QuickTime do: the edit list names the
// ranges to show, and every sample stays in the file. The index has to come
// last, as FFmpeg writes it without faststart.
export function trimFilm(
	source: string,
	output: string,
	ranges: [start: number, end: number][],
): void {
	const top = boxesIn(readFileSync(source));
	const moov = top.at(-1);
	if (moov?.type !== "moov") throw new Error("the index is not at the end");
	const timescale = child(moov.body, "mvhd").readUInt32BE(12);
	const length =
		ranges.reduce((total, [start, end]) => total + end - start, 0) * timescale;
	const rewrite = (data: Buffer, mediaTimescale: number): Buffer =>
		Buffer.concat(
			boxesIn(data).map(({ type, body }) => {
				if (type === "mvhd")
					return writeBox({ type, body: withLength(body, 16, length) });
				if (type === "tkhd")
					return writeBox({ type, body: withLength(body, 20, length) });
				if (type === "trak") {
					const scale = child(child(body, "mdia"), "mdhd").readUInt32BE(12);
					return writeBox({ type, body: rewrite(body, scale) });
				}
				if (type === "edts")
					return writeBox({ type, body: rewrite(body, mediaTimescale) });
				if (type !== "elst") return writeBox({ type, body });
				const mediaStart = body.readInt32BE(12);
				const list = Buffer.alloc(8 + ranges.length * 12);
				list.writeUInt32BE(ranges.length, 4);
				ranges.forEach(([start, end], index) => {
					const at = 8 + index * 12;
					list.writeUInt32BE(Math.round((end - start) * timescale), at);
					list.writeInt32BE(
						mediaStart + Math.round(start * mediaTimescale),
						at + 4,
					);
					list.writeUInt32BE(0x10000, at + 8);
				});
				return writeBox({ type, body: list });
			}),
		);
	writeFileSync(
		output,
		Buffer.concat([
			...top.slice(0, -1).map(writeBox),
			writeBox({ type: "moov", body: rewrite(moov.body, 0) }),
		]),
	);
}

// Ends a film with a picture that has no length, as some recorders do. Its
// edit list ends where that picture starts.
export function endWithoutLength(source: string, output: string): void {
	const top = boxesIn(readFileSync(source));
	const moov = top.at(-1);
	if (moov?.type !== "moov") throw new Error("the index is not at the end");
	const timescale = child(moov.body, "mvhd").readUInt32BE(12);
	const rewriteTrack = (track: Buffer): Buffer => {
		const mediaHeader = child(child(track, "mdia"), "mdhd");
		const table = child(
			child(child(child(track, "mdia"), "minf"), "stbl"),
			"stts",
		);
		const count = table.readUInt32BE(8);
		const step = table.readUInt32BE(12);
		const length = (count - 1) * step;
		const shown = Math.floor(
			(length * timescale) / mediaHeader.readUInt32BE(12),
		);
		const rewrite = (data: Buffer): Buffer =>
			Buffer.concat(
				boxesIn(data).map(({ type, body }) => {
					if (["mdia", "minf", "stbl", "edts"].includes(type))
						return writeBox({ type, body: rewrite(body) });
					if (type === "mdhd")
						return writeBox({ type, body: withLength(body, 16, length) });
					if (type === "tkhd")
						return writeBox({ type, body: withLength(body, 20, shown) });
					if (type === "elst")
						return writeBox({ type, body: withLength(body, 8, shown) });
					if (type !== "stts") return writeBox({ type, body });
					const steps = Buffer.alloc(24);
					[2, count - 1, step, 1, 0].forEach((value, index) => {
						steps.writeUInt32BE(value, 4 + index * 4);
					});
					return writeBox({ type, body: steps });
				}),
			);
		return rewrite(track);
	};
	const tracks = boxesIn(moov.body).map(({ type, body }) =>
		type === "trak" && child(child(body, "mdia"), "hdlr").includes("vide")
			? writeBox({ type, body: rewriteTrack(body) })
			: writeBox({ type, body }),
	);
	writeFileSync(
		output,
		Buffer.concat([
			...top.slice(0, -1).map(writeBox),
			writeBox({ type: "moov", body: Buffer.concat(tracks) }),
		]),
	);
}

function toneLevel(samples: Float32Array, frequency: number): number {
	const step = 2 * Math.cos((2 * Math.PI * frequency) / 48_000);
	let a = 0;
	let b = 0;
	for (const sample of samples) [a, b] = [sample + step * a - b, a];
	return (
		(2 * Math.sqrt(Math.max(a * a + b * b - step * a * b, 0))) / samples.length
	);
}

const inputArgs = (path: string, everySample: boolean) => [
	...(everySample ? ["-ignore_editlist", "1"] : []),
	"-i",
	path,
];

// Counts the seconds of sound of each part. With everySample the edit list is
// ignored, so it reads all that the file holds.
export function readSound(path: string, everySample = false) {
	const sound = ffmpeg([
		...inputArgs(path, everySample),
		"-map",
		"0:a:0",
		"-ar",
		"48000",
		"-ac",
		"1",
		"-f",
		"f32le",
		"-",
	]);
	const samples = new Float32Array(
		sound.buffer.slice(
			sound.byteOffset,
			sound.byteOffset + sound.length - (sound.length % 4),
		),
	);
	const window = 4800;
	let trimmedSound = 0;
	for (let at = 0; at + window <= samples.length; at += window) {
		const part = samples.subarray(at, at + window);
		if (toneLevel(part, TRIMMED.tone) > toneLevel(part, VISIBLE.tone))
			trimmedSound += window / 48_000;
	}
	return { soundSeconds: samples.length / 48_000, trimmedSound };
}

// Counts the pictures of each part as well.
export function readFilm(path: string, everySample = false) {
	const pixels = ffmpeg([
		...inputArgs(path, everySample),
		"-map",
		"0:v:0",
		"-vf",
		"scale=2:2",
		"-fps_mode",
		"passthrough",
		"-pix_fmt",
		"rgb24",
		"-f",
		"rawvideo",
		"-",
	]);
	let trimmedPictures = 0;
	const pictures = pixels.length / 12;
	for (let at = 0; at < pixels.length; at += 12) {
		if ((pixels[at] ?? 0) > (pixels[at + 2] ?? 0)) trimmedPictures++;
	}
	return { pictures, trimmedPictures, ...readSound(path, everySample) };
}
