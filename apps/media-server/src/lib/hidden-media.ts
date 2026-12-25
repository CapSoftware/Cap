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

// The answer is a list of streams when it depends on their last picture. FFmpeg
// guesses the length of a last one that has none.
async function marksHiddenMedia(
	stdout: ReadableStream<Uint8Array>,
): Promise<true | string[]> {
	const hiddenSound = new Map<string, number[]>();
	const hiddenPictures = new Map<string, number>();
	const lastHidden = new Map<string, number>();
	const decoder = new TextDecoder();
	let rest = "";
	for await (const chunk of stdout) {
		const lines = (rest + decoder.decode(chunk, { stream: true })).split("\n");
		rest = lines.pop() ?? "";
		for (const line of lines) {
			const [type, stream = "", length, flags] = line.split(",");
			if (type === "video") {
				const total =
					(hiddenPictures.get(stream) ?? 0) + (lastHidden.get(stream) ?? 0);
				if (total > HIDDEN_PICTURE_SECONDS) return true;
				hiddenPictures.set(stream, total);
				lastHidden.set(stream, flags?.includes("D") ? Number(length) || 0 : 0);
			}
			if (type !== "audio" || !flags?.includes("D")) continue;
			const [packets = 0, seconds = 0] = hiddenSound.get(stream) ?? [];
			const total = seconds + (Number(length) || 0);
			const isEncoderStart =
				packets < ENCODER_START_PACKETS &&
				total <= LONGEST_ENCODER_START_SECONDS;
			if (total > HIDDEN_MEDIA_SECONDS && !isEncoderStart) return true;
			hiddenSound.set(stream, [packets + 1, total]);
		}
	}
	return [...lastHidden]
		.filter(([, seconds]) => seconds > HIDDEN_PICTURE_SECONDS)
		.map(([stream]) => stream);
}

async function readLastPictureSeconds(
	inputPath: string,
	stream: string,
	abortSignal: AbortSignal,
): Promise<number> {
	const proc = registerSubprocess(
		spawn({
			cmd: [
				"ffprobe",
				"-v",
				"error",
				"-ignore_editlist",
				"1",
				"-select_streams",
				stream,
				"-show_entries",
				"packet=dts_time:stream=duration",
				"-of",
				"csv",
				inputPath,
			],
			stdout: "pipe",
			stderr: "ignore",
		}),
	);
	const stop = () => void terminateProcess(proc);
	abortSignal.addEventListener("abort", stop, { once: true });
	try {
		let lastStart = Number.NaN;
		let end = Number.NaN;
		let rest = "";
		const decoder = new TextDecoder();
		for await (const chunk of proc.stdout as ReadableStream<Uint8Array>) {
			const lines = (rest + decoder.decode(chunk, { stream: true })).split(
				"\n",
			);
			rest = lines.pop() ?? "";
			for (const line of lines) {
				const [section, seconds] = line.split(",");
				if (section === "packet") lastStart = Number(seconds);
				if (section === "stream") end = Number(seconds);
			}
		}
		return end - lastStart;
	} finally {
		abortSignal.removeEventListener("abort", stop);
		await terminateProcess(proc);
	}
}

// Whether a file holds picture or sound that its edit list hides. FFmpeg marks
// those packets as discarded: it drops them when it decodes and keeps them when
// it copies. A file FFmpeg cannot open counts as holding some, and one it does
// not finish reading in time as holding none.
export async function holdsHiddenMedia(
	inputPath: string,
	abortSignal?: AbortSignal,
	timeoutMs = CHECK_TIMEOUT_MS + file(inputPath).size / CHECK_BYTES_PER_MS,
): Promise<boolean> {
	abortSignal?.throwIfAborted();
	if (await isMatroska(file(inputPath)).catch(() => false)) return false;
	const proc = registerSubprocess(
		spawn({
			cmd: [
				"ffprobe",
				"-v",
				"error",
				"-show_entries",
				"packet=codec_type,stream_index,duration_time,flags",
				"-of",
				"csv=p=0",
				inputPath,
			],
			stdout: "pipe",
			stderr: "ignore",
		}),
	);
	let timedOut = false;
	const stop = () => void terminateProcess(proc);
	const timer = setTimeout(() => {
		timedOut = true;
		stop();
	}, timeoutMs);
	abortSignal?.addEventListener("abort", stop, { once: true });
	try {
		const marks = await marksHiddenMedia(
			proc.stdout as ReadableStream<Uint8Array>,
		);
		if (marks === true) return true;
		const exitCode = await proc.exited;
		abortSignal?.throwIfAborted();
		if (exitCode === 0) {
			const signal = AbortSignal.any([
				...(abortSignal ? [abortSignal] : []),
				AbortSignal.timeout(timeoutMs),
			]);
			for (const stream of marks) {
				if (signal.aborted) break;
				const seconds = await readLastPictureSeconds(inputPath, stream, signal);
				abortSignal?.throwIfAborted();
				if (seconds > HIDDEN_PICTURE_SECONDS) return true;
			}
			return false;
		}
		console.warn(
			`[hidden-media] Could not read every packet of the source (${timedOut ? "timed out" : `exit ${exitCode}`})`,
		);
		return !timedOut;
	} finally {
		clearTimeout(timer);
		abortSignal?.removeEventListener("abort", stop);
		await terminateProcess(proc);
	}
}
