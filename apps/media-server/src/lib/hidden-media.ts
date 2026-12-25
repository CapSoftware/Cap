import { type BunFile, file } from "bun";
import { spawn } from "./media-spawn";
import { registerSubprocess, terminateProcess } from "./subprocess";

// An encoder's own start is hidden too, about 0.02 to 0.05 seconds of sound.
export const HIDDEN_MEDIA_SECONDS = 0.1;
// The last picture of an untrimmed file can have no length and count as hidden.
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

async function marksHiddenMedia(
	stdout: ReadableStream<Uint8Array>,
): Promise<boolean> {
	const hiddenSeconds = new Map<string, number>();
	const decoder = new TextDecoder();
	let rest = "";
	for await (const chunk of stdout) {
		const lines = (rest + decoder.decode(chunk, { stream: true })).split("\n");
		rest = lines.pop() ?? "";
		for (const line of lines) {
			const [type, stream = "", length, flags] = line.split(",");
			if (type !== "video" && type !== "audio") continue;
			if (!flags?.includes("D")) continue;
			const total = (hiddenSeconds.get(stream) ?? 0) + (Number(length) || 0);
			const allowed =
				type === "video" ? HIDDEN_PICTURE_SECONDS : HIDDEN_MEDIA_SECONDS;
			if (total > allowed) return true;
			hiddenSeconds.set(stream, total);
		}
	}
	return false;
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
		if (await marksHiddenMedia(proc.stdout as ReadableStream<Uint8Array>))
			return true;
		const exitCode = await proc.exited;
		abortSignal?.throwIfAborted();
		if (exitCode === 0) return false;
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
