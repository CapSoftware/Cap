import { type BunFile, file } from "bun";
import { spawn } from "./media-spawn";
import { registerSubprocess, terminateProcess } from "./subprocess";

// An encoder's own start is hidden too. That is up to two packets of sound,
// which last longer at a lower sample rate.
export const HIDDEN_MEDIA_SECONDS = 0.1;
const ENCODER_START_PACKETS = 2;
const LONGEST_ENCODER_START_SECONDS = 0.26;
// The last picture of an untrimmed file can have no length and be hidden.
const HIDDEN_PICTURE_SECONDS = 0.001;
const CHECK_TIMEOUT_MS = 60_000;
const CHECK_BYTES_PER_MS = 20_000;
const MATROSKA_MAGIC = [0x1a, 0x45, 0xdf, 0xa3];

// Matroska and WebM have no edit list, so nothing in them can be hidden.
async function isMatroska(source: BunFile): Promise<boolean> {
	const head = new Uint8Array(
		await source.slice(0, MATROSKA_MAGIC.length).arrayBuffer(),
	);
	return MATROSKA_MAGIC.every((byte, index) => head[index] === byte);
}

async function* readRows(
	args: string[],
	signal: AbortSignal,
): AsyncGenerator<string[][]> {
	signal.throwIfAborted();
	const proc = registerSubprocess(
		spawn({
			cmd: ["ffprobe", "-v", "error", "-of", "csv", ...args],
			stdout: "pipe",
			stderr: "ignore",
		}),
	);
	const stop = () => void terminateProcess(proc);
	signal.addEventListener("abort", stop, { once: true });
	try {
		const decoder = new TextDecoder();
		let rest = "";
		for await (const chunk of proc.stdout as ReadableStream<Uint8Array>) {
			const lines = (rest + decoder.decode(chunk, { stream: true })).split(
				"\n",
			);
			rest = lines.pop() ?? "";
			yield lines.map((line) => line.split(","));
		}
		const exitCode = await proc.exited;
		signal.throwIfAborted();
		if (exitCode !== 0) throw new Error(`ffprobe exited with ${exitCode}`);
	} finally {
		signal.removeEventListener("abort", stop);
		await terminateProcess(proc);
	}
}

// The answer is a list of streams when it depends on their last picture. FFmpeg
// guesses the length of a last one that has none.
async function marksHiddenMedia(
	inputPath: string,
	signal: AbortSignal,
): Promise<true | string[]> {
	const hiddenSound = new Map<string, number[]>();
	const hiddenPictures = new Map<string, number>();
	const lastHidden = new Map<string, number>();
	const entries = "packet=codec_type,stream_index,duration_time,flags";
	for await (const rows of readRows(
		["-show_entries", entries, inputPath],
		signal,
	)) {
		for (const [, type, stream = "", length, flags] of rows) {
			const hidden = flags?.includes("D") ? Number(length) || 0 : 0;
			if (type === "video") {
				const total =
					(hiddenPictures.get(stream) ?? 0) + (lastHidden.get(stream) ?? 0);
				if (total > HIDDEN_PICTURE_SECONDS) return true;
				hiddenPictures.set(stream, total);
				lastHidden.set(stream, hidden);
			}
			if (type === "audio" && hidden > 0) {
				const [packets = 0, seconds = 0] = hiddenSound.get(stream) ?? [];
				const total = seconds + hidden;
				const isEncoderStart =
					packets < ENCODER_START_PACKETS &&
					total <= LONGEST_ENCODER_START_SECONDS;
				if (total > HIDDEN_MEDIA_SECONDS && !isEncoderStart) return true;
				hiddenSound.set(stream, [packets + 1, total]);
			}
		}
	}
	return [...lastHidden]
		.filter(([, seconds]) => seconds > HIDDEN_PICTURE_SECONDS)
		.map(([stream]) => stream);
}

async function readLastPictureSeconds(
	inputPath: string,
	stream: string,
	signal: AbortSignal,
): Promise<number> {
	let lastStart = Number.NaN;
	let end = Number.NaN;
	const entries = "packet=dts_time:stream=duration";
	for await (const rows of readRows(
		[
			...["-ignore_editlist", "1", "-select_streams", stream],
			...["-show_entries", entries, inputPath],
		],
		signal,
	)) {
		for (const [section, seconds] of rows) {
			if (section === "packet") lastStart = Number(seconds);
			if (section === "stream") end = Number(seconds);
		}
	}
	if (Number.isNaN(end - lastStart))
		throw new Error("the last picture has no known length");
	return end - lastStart;
}

// Whether a file holds picture or sound that its edit list hides. FFmpeg marks
// those packets as discarded: it drops them when it decodes and keeps them when
// it copies. A file it cannot read counts as holding some, and one it does not
// finish reading in time as holding none.
export async function holdsHiddenMedia(
	inputPath: string,
	abortSignal?: AbortSignal,
	timeoutMs = CHECK_TIMEOUT_MS + file(inputPath).size / CHECK_BYTES_PER_MS,
): Promise<boolean> {
	abortSignal?.throwIfAborted();
	if (await isMatroska(file(inputPath)).catch(() => false)) return false;
	const deadline = AbortSignal.timeout(timeoutMs);
	const signal = abortSignal
		? AbortSignal.any([abortSignal, deadline])
		: deadline;
	try {
		const marks = await marksHiddenMedia(inputPath, signal);
		if (marks === true) return true;
		for (const stream of marks) {
			const seconds = await readLastPictureSeconds(inputPath, stream, signal);
			if (seconds > HIDDEN_PICTURE_SECONDS) return true;
		}
		return false;
	} catch (error) {
		abortSignal?.throwIfAborted();
		console.warn(
			`[hidden-media] Could not check the whole source: ${error instanceof Error ? error.message : error}`,
		);
		return !deadline.aborted;
	}
}
