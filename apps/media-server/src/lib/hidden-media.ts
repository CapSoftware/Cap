import { type BunFile, file } from "bun";
import { spawn } from "./media-spawn";
import { registerSubprocess, terminateProcess } from "./subprocess";

// An encoder's own start is hidden too, about 0.02 to 0.05 seconds of sound.
export const HIDDEN_MEDIA_SECONDS = 0.1;
const HIDDEN_MEDIA_TIMEOUT_MS = 60_000;
const MATROSKA_MAGIC = [0x1a, 0x45, 0xdf, 0xa3];

// Matroska and WebM have no edit list, so nothing in them can be hidden.
async function isMatroska(source: BunFile): Promise<boolean> {
	const head = new Uint8Array(
		await source.slice(0, MATROSKA_MAGIC.length).arrayBuffer(),
	);
	return MATROSKA_MAGIC.every((byte, index) => head[index] === byte);
}

interface PacketMarks {
	hides: boolean;
	// Where the last packet to be shown starts and where the last one ends.
	lastShownStart: number;
	shownEnd: number;
	hiddenStarts: number[];
}

const NOTHING_HIDDEN: PacketMarks = {
	hides: false,
	lastShownStart: 0,
	shownEnd: 0,
	hiddenStarts: [],
};

async function readPacketMarks(
	stdout: ReadableStream<Uint8Array>,
	stopWhenHidden: boolean,
): Promise<PacketMarks> {
	const hidden = new Map<string, number>();
	const marks: PacketMarks = { ...NOTHING_HIDDEN, hiddenStarts: [] };
	const decoder = new TextDecoder();
	let rest = "";
	for await (const chunk of stdout) {
		const lines = (rest + decoder.decode(chunk, { stream: true })).split("\n");
		rest = lines.pop() ?? "";
		for (const line of lines) {
			const [type = "", pts = "", length = "", flags = ""] = line.split(",");
			if (type !== "video" && type !== "audio") continue;
			const start = Number(pts) || 0;
			const duration = Number(length) || 0;
			if (!flags.includes("D")) {
				marks.lastShownStart = Math.max(marks.lastShownStart, start);
				marks.shownEnd = Math.max(marks.shownEnd, start + duration);
				continue;
			}
			marks.hiddenStarts.push(start);
			const total = (hidden.get(type) ?? 0) + duration;
			hidden.set(type, total);
			if (total > HIDDEN_MEDIA_SECONDS) {
				marks.hides = true;
				if (stopWhenHidden) return marks;
			}
		}
	}
	return marks;
}

// Reads which packets of a local file its edit list hides. FFmpeg marks those
// packets as discarded. It drops them when it decodes and keeps them when it
// copies. Null when the file cannot be read to the end in time.
async function readHiddenMedia(
	inputPath: string,
	stopWhenHidden: boolean,
	abortSignal?: AbortSignal,
	timeoutMs = HIDDEN_MEDIA_TIMEOUT_MS,
): Promise<PacketMarks | null> {
	abortSignal?.throwIfAborted();
	if (/^https?:\/\//i.test(inputPath)) {
		console.warn("[hidden-media] Only a local file is checked");
		return null;
	}
	if (await isMatroska(file(inputPath)).catch(() => false))
		return NOTHING_HIDDEN;
	const proc = registerSubprocess(
		spawn({
			cmd: [
				"ffprobe",
				"-v",
				"error",
				"-show_entries",
				"packet=codec_type,pts_time,duration_time,flags",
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
		const marks = await readPacketMarks(
			proc.stdout as ReadableStream<Uint8Array>,
			stopWhenHidden,
		);
		if (marks.hides && stopWhenHidden) return marks;
		const exitCode = await proc.exited;
		abortSignal?.throwIfAborted();
		if (!timedOut && exitCode === 0) return marks;
		console.warn(
			`[hidden-media] Could not read every packet of the source (${timedOut ? "timed out" : `exit ${exitCode}`})`,
		);
		return null;
	} finally {
		clearTimeout(timer);
		abortSignal?.removeEventListener("abort", stop);
		await terminateProcess(proc);
	}
}

// Whether a local file holds picture or sound that its edit list hides. One
// that cannot be read in time counts as hiding nothing.
export async function holdsHiddenMedia(
	inputPath: string,
	abortSignal?: AbortSignal,
	timeoutMs?: number,
): Promise<boolean> {
	const marks = await readHiddenMedia(inputPath, true, abortSignal, timeoutMs);
	return marks?.hides ?? false;
}

// How long the part of a trimmed file is that it shows. Null for a file that
// is not trimmed. The length the file names is used when its packets agree, and
// otherwise the last picture shown lasts until the first hidden one.
export async function visibleSecondsOfTrimmed(
	inputPath: string,
	namedSeconds: number,
): Promise<number | null> {
	const marks = await readHiddenMedia(inputPath, false);
	if (!marks?.hides) return null;
	const { lastShownStart, shownEnd, hiddenStarts } = marks;
	if (namedSeconds > lastShownStart) return namedSeconds;
	const nextHidden = hiddenStarts
		.filter((start) => start > lastShownStart)
		.reduce((first, start) => Math.min(first, start), Number.POSITIVE_INFINITY);
	return Number.isFinite(nextHidden) ? nextHidden : shownEnd;
}
