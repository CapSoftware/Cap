import { createHash } from "node:crypto";
import { setTimeout as sleep } from "node:timers/promises";
import { file } from "bun";
import { z } from "zod";
import type { VideoMetadata } from "./job-manager";
import { encodeCapForRequestedLength } from "./media-common";
import { probeVideoFile } from "./media-probe";
import { fetchMedia } from "./media-transfer";
import {
	normalizeVideoInputExtension,
	planSpeculativeProcess,
	runTranscodeCommand,
	type SpeculativeProcessPlan,
	sourceHasAudio,
	uploadFileToS3,
	uploadToS3,
	type VideoProcessingOptions,
} from "./media-video";
import {
	multipartObjectEtag,
	ProgressiveSourceUnavailableError,
	readProgressiveSource,
} from "./progressive-source";
import { createTempFile, type TempFileHandle } from "./temp-files";
import {
	type VideoInputCondition,
	validateVideoInput,
} from "./video-input-validation";

export const MAX_PREFETCH_PARTS = 400;
const MAX_PREFETCH_SOURCE_BYTES = 2 * 1024 ** 3;
const PREFETCH_LIFETIME_MS = 4 * 60 * 60_000;
const PREFETCH_IDLE_MS = 15 * 60_000;
const PREFETCH_PLAN_ATTEMPTS = 3;
const HEARTBEAT_INTERVAL_MS = 5_000;
const HEARTBEAT_STALE_MS = 20_000;
// A job starts once the upload is complete, which the prefetch sees within a
// poll or two. After that it only finishes the encode and stores the output.
const SOURCE_COMPLETE_WAIT_MS = 8_000;
const FINISH_WAIT_MS = 60_000;
// Each read the job makes of the prefetch is bounded too, so a stalled request
// becomes a miss instead of holding the job past the waits above.
const MANIFEST_REQUEST_TIMEOUT_MS = 5_000;
const OUTPUT_DOWNLOAD_MIN_MS = 30_000;
const OUTPUT_DOWNLOAD_MIN_BYTES_PER_MS = 20_000;
const MANIFEST_POLL_MS = 250;
// The web app deletes a cancelled prefetch's files after about 60s, so the last
// write has to end before then or it would bring the manifest back.
const FINAL_MANIFEST_TIMEOUT_MS = 20_000;

const processingFields = {
	maxWidth: z.number().max(4096).optional(),
	maxHeight: z.number().max(4096).optional(),
	crf: z.number().min(0).max(51).optional(),
	preset: z.enum(["ultrafast", "fast", "medium", "slow"]).optional(),
	remuxOnly: z.boolean().optional(),
	normalizeH264Level: z.boolean().optional(),
	maxOutputSeconds: z.number().positive().optional(),
};

export const prefetchRequestSchema = z.object({
	videoId: z.string().min(1).max(64),
	userId: z.string().min(1).max(64),
	inputExtension: z.string().max(16).optional(),
	partUrls: z.array(z.string().url()).min(1).max(MAX_PREFETCH_PARTS),
	outputPresignedUrl: z.string().url(),
	manifestPresignedUrl: z.string().url(),
	cancelPresignedUrl: z.string().url().optional(),
	...processingFields,
});

export type PrefetchRequest = z.infer<typeof prefetchRequestSchema>;

export const prefetchLookupSchema = z.object({
	manifestUrl: z.string().url(),
	outputUrl: z.string().url(),
});

export type PrefetchLookup = z.infer<typeof prefetchLookupSchema>;

const manifestSchema = z.discriminatedUnion("state", [
	z.object({
		state: z.literal("running"),
		heartbeatAt: z.number(),
		sourceComplete: z.boolean().optional(),
	}),
	z.object({
		state: z.literal("failed"),
		reason: z.string(),
	}),
	z.object({
		state: z.literal("ready"),
		sourceEtag: z.string(),
		partSizes: z.array(z.number().int().positive()).min(1),
		planKey: z.string(),
		outputBytes: z.number().int().positive(),
		outputSha256: z.string().regex(/^[0-9a-f]{64}$/),
		sourceCondition: z.enum(["clean", "damaged"]).optional(),
	}),
]);

type PrefetchManifest = z.infer<typeof manifestSchema>;

// The options processVideo is given for a request, shared by the prefetch and
// the process job so both plan the same encode.
export function processVideoOptionsFor(source: {
	maxWidth?: number;
	maxHeight?: number;
	crf?: number;
	preset?: VideoProcessingOptions["preset"];
	remuxOnly?: boolean;
	normalizeH264Level?: boolean;
	maxOutputSeconds?: number;
}): VideoProcessingOptions & { maxOutputSeconds?: number } {
	return {
		maxWidth: source.maxWidth,
		maxHeight: source.maxHeight,
		crf: source.crf,
		preset: source.preset,
		remuxOnly: source.remuxOnly,
		normalizeH264Level: source.normalizeH264Level,
		maxOutputSeconds: source.maxOutputSeconds,
	};
}

function isWebmExtension(extension: string | undefined) {
	return extension?.toLowerCase().replace(/^\./, "") === "webm";
}

function requestedLength(maxOutputSeconds: number | undefined) {
	return maxOutputSeconds
		? encodeCapForRequestedLength(maxOutputSeconds)
		: undefined;
}

// An unreadable marker counts as absent, so a storage blip cannot stop a healthy
// prefetch. The next check reads it again.
async function isCancelled(url: string | undefined): Promise<boolean> {
	if (!url) return false;
	try {
		const response = await fetchMedia(url, {
			signal: AbortSignal.timeout(MANIFEST_REQUEST_TIMEOUT_MS),
		});
		await response.body?.cancel();
		return response.ok;
	} catch {
		return false;
	}
}

async function putManifest(
	url: string,
	manifest: PrefetchManifest,
	signal?: AbortSignal,
) {
	await uploadToS3(
		new TextEncoder().encode(JSON.stringify(manifest)),
		url,
		"application/json",
		signal,
	);
}

async function sha256File(path: string): Promise<string> {
	const hash = createHash("sha256");
	for await (const chunk of file(path).stream()) hash.update(chunk);
	return hash.digest("hex");
}

async function sourceEtagFromFile(
	path: string,
	partSizes: readonly number[],
): Promise<string | null> {
	const source = file(path);
	if (source.size !== partSizes.reduce((total, size) => total + size, 0))
		return null;
	const parts: { etag: string }[] = [];
	let offset = 0;
	for (const size of partSizes) {
		const bytes = await source.slice(offset, offset + size).arrayBuffer();
		const digest = createHash("md5")
			.update(new Uint8Array(bytes))
			.digest("hex");
		parts.push({ etag: `"${digest}"` });
		offset += size;
	}
	return multipartObjectEtag(parts);
}

interface SpeculativeEncoder {
	plan: SpeculativeProcessPlan;
	output: TempFileHandle;
	input: WritableStreamDefaultWriter<Uint8Array>;
	done: Promise<void>;
	error: () => unknown;
}

interface SourceValidator {
	input: WritableStreamDefaultWriter<Uint8Array>;
	condition: Promise<VideoInputCondition | undefined>;
	feeding: boolean;
}

// The process job decodes a WebM source strictly to see whether it is damaged.
// The prefetch runs the same decode on the bytes as they arrive, so a job that
// takes the prefetch's encode does not have to wait for it.
function startSourceValidator(signal: AbortSignal): SourceValidator {
	const stream = new TransformStream<Uint8Array, Uint8Array>();
	const condition = validateVideoInput(
		stream.readable,
		signal,
		PREFETCH_LIFETIME_MS,
	).catch(() => undefined);
	return { input: stream.writable.getWriter(), condition, feeding: true };
}

async function feedSourceValidator(
	validator: SourceValidator,
	bytes: Uint8Array,
) {
	if (!validator.feeding) return;
	await validator.input.write(bytes).catch(() => {
		validator.feeding = false;
	});
}

export async function startSpeculativeEncoder(
	sourcePath: string,
	request: PrefetchRequest,
	signal: AbortSignal,
): Promise<SpeculativeEncoder | null> {
	const metadata = await probeVideoFile(sourcePath);
	const output = await createTempFile(".mp4");
	let plan: SpeculativeProcessPlan | null;
	try {
		plan = await planSpeculativeProcess(
			sourcePath,
			metadata,
			processVideoOptionsFor({
				...request,
				maxOutputSeconds: requestedLength(request.maxOutputSeconds),
			}),
			output.path,
			signal,
		);
	} catch (error) {
		await output.cleanup();
		throw error;
	}
	if (!plan) {
		await output.cleanup();
		return null;
	}
	const stream = new TransformStream<Uint8Array, Uint8Array>();
	let failure: unknown = null;
	const done = runTranscodeCommand(
		plan.args,
		output.path,
		0,
		PREFETCH_LIFETIME_MS,
		undefined,
		signal,
		{ startMs: PREFETCH_IDLE_MS + 60_000, stallMs: PREFETCH_IDLE_MS + 60_000 },
		stream.readable,
	);
	done.catch((error: unknown) => {
		failure = error;
		// If ffmpeg never started, nothing reads the stream, and both a write and
		// an abort of the writer would wait forever.
		void stream.readable.cancel(error).catch(() => {});
	});
	const input = stream.writable.getWriter();
	try {
		await Promise.race([
			input.write(new Uint8Array(await file(sourcePath).arrayBuffer())),
			done,
		]);
	} catch (error) {
		void input.abort().catch(() => {});
		await done.catch(() => {});
		await output.cleanup();
		throw error;
	}
	return { plan, output, input, done, error: () => failure };
}

export interface PrefetchOutcome {
	outcome: "ready" | "skipped" | "failed";
	reason?: string;
	parts?: number;
	sourceBytes?: number;
	tailMs?: number;
	durationMs: number;
}

// Reads a recording's upload while it is still being made and runs the encode
// the process job would run, so the job can take the result instead of
// encoding after the upload ends. The manifest tells the job what was done.
export async function runProgressivePrefetch(
	request: PrefetchRequest,
	signal: AbortSignal,
	options: {
		pollIntervalMs?: number;
		cancelCheckIntervalMs?: number;
		onSourceComplete?: () => void;
	} = {},
): Promise<PrefetchOutcome> {
	const startedAt = performance.now();
	if (await isCancelled(request.cancelPresignedUrl))
		return {
			outcome: "failed",
			reason: "cancelled",
			durationMs: performance.now() - startedAt,
		};
	const cancelled = new AbortController();
	const lifetime = AbortSignal.any([
		signal,
		cancelled.signal,
		AbortSignal.timeout(PREFETCH_LIFETIME_MS),
	]);
	// Storage may hold the manifest even if this write fails, and the web app may
	// have deleted the files after reading it, so nothing is written afterwards.
	let finalWriteStarted = false;
	const putFinalManifest = async (manifest: PrefetchManifest) => {
		lifetime.throwIfAborted();
		finalWriteStarted = true;
		await putManifest(
			request.manifestPresignedUrl,
			manifest,
			AbortSignal.any([
				lifetime,
				AbortSignal.timeout(FINAL_MANIFEST_TIMEOUT_MS),
			]),
		);
	};
	const source = await createTempFile(
		normalizeVideoInputExtension(request.inputExtension),
	);
	const writer = file(source.path).writer();
	let writerEnded = false;
	const endWriter = async () => {
		if (writerEnded) return;
		writerEnded = true;
		await writer.end();
	};
	let encoder: SpeculativeEncoder | null = null;
	let planAttempts = 0;
	let skipped = false;
	const validator = isWebmExtension(request.inputExtension)
		? startSourceValidator(lifetime)
		: null;
	// Heartbeats are written one after another and stopped before the final
	// manifest, so a late heartbeat cannot replace it.
	let beating = Promise.resolve();
	let sourceComplete = false;
	const beat = () => {
		beating = beating.then(() =>
			putManifest(
				request.manifestPresignedUrl,
				{ state: "running", heartbeatAt: Date.now(), sourceComplete },
				lifetime,
			).catch(() => {}),
		);
		return beating;
	};
	await beat();
	const heartbeat = setInterval(() => void beat(), HEARTBEAT_INTERVAL_MS);
	const cancelWatch = setInterval(async () => {
		if (await isCancelled(request.cancelPresignedUrl)) cancelled.abort();
	}, options.cancelCheckIntervalMs ?? HEARTBEAT_INTERVAL_MS);
	const stopHeartbeat = async () => {
		clearInterval(heartbeat);
		await beating;
	};

	try {
		const result = await readProgressiveSource({
			partUrls: request.partUrls,
			signal: lifetime,
			maxBytes: MAX_PREFETCH_SOURCE_BYTES,
			idleTimeoutMs: PREFETCH_IDLE_MS,
			pollIntervalMs: options.pollIntervalMs,
			onPart: async (bytes) => {
				writer.write(bytes);
				await writer.flush();
				if (validator) await feedSourceValidator(validator, bytes);
				if (skipped) return;
				if (!encoder) {
					planAttempts++;
					try {
						encoder = await startSpeculativeEncoder(
							source.path,
							request,
							lifetime,
						);
						if (!encoder) skipped = true;
					} catch (error) {
						if (planAttempts >= PREFETCH_PLAN_ATTEMPTS) throw error;
					}
					return;
				}
				if (encoder.error()) throw encoder.error();
				await encoder.input.write(bytes);
			},
		});
		await endWriter();
		const sourceDoneAt = performance.now();
		sourceComplete = true;
		options.onSourceComplete?.();
		void beat();

		if (!encoder) {
			const reason = skipped ? "no transcode" : "source never planned";
			await stopHeartbeat();
			await putFinalManifest({ state: "failed", reason });
			return {
				outcome: skipped ? "skipped" : "failed",
				reason,
				parts: result.parts.length,
				sourceBytes: result.totalBytes,
				durationMs: performance.now() - startedAt,
			};
		}
		const active: SpeculativeEncoder = encoder;
		await active.input.close();
		if (validator?.feeding) await validator.input.close().catch(() => {});
		const [, sourceCondition] = await Promise.all([
			active.done,
			validator?.condition,
		]);
		const tailMs = performance.now() - sourceDoneAt;
		const outputBytes = file(active.output.path).size;
		const outputSha256 = await sha256File(active.output.path);
		await uploadFileToS3(
			active.output.path,
			request.outputPresignedUrl,
			"video/mp4",
			lifetime,
		);
		await stopHeartbeat();
		await putFinalManifest({
			state: "ready",
			sourceEtag: result.objectEtag,
			partSizes: result.parts.map((part) => part.size),
			planKey: active.plan.key,
			outputBytes,
			outputSha256,
			...(sourceCondition ? { sourceCondition } : {}),
		});
		return {
			outcome: "ready",
			parts: result.parts.length,
			sourceBytes: result.totalBytes,
			tailMs,
			durationMs: performance.now() - startedAt,
		};
	} catch (error) {
		const reason = cancelled.signal.aborted
			? "cancelled"
			: error instanceof ProgressiveSourceUnavailableError
				? error.reason
				: error instanceof Error
					? error.message.slice(0, 200)
					: String(error);
		await stopHeartbeat();
		if (!finalWriteStarted)
			await putManifest(
				request.manifestPresignedUrl,
				{ state: "failed", reason },
				AbortSignal.timeout(FINAL_MANIFEST_TIMEOUT_MS),
			).catch(() => {});
		return {
			outcome: "failed",
			reason,
			durationMs: performance.now() - startedAt,
		};
	} finally {
		clearInterval(heartbeat);
		clearInterval(cancelWatch);
		await endWriter().catch(() => {});
		const active = encoder as SpeculativeEncoder | null;
		if (active) {
			await active.input.abort().catch(() => {});
			await active.done.catch(() => {});
			await active.output.cleanup();
		}
		if (validator) {
			await validator.input.abort().catch(() => {});
			await validator.condition;
		}
		await source.cleanup();
	}
}

async function readManifest(
	url: string,
	jobSignal: AbortSignal,
	timeoutMs: number,
): Promise<PrefetchManifest | null> {
	const signal = AbortSignal.any([jobSignal, AbortSignal.timeout(timeoutMs)]);
	const response = await fetchMedia(url, { signal });
	if (response.status === 404 || response.status === 403) {
		await response.body?.cancel();
		return null;
	}
	if (!response.ok) {
		await response.body?.cancel();
		throw new Error(`Prefetch manifest returned ${response.status}`);
	}
	const parsed = manifestSchema.safeParse(await response.json());
	return parsed.success ? parsed.data : null;
}

export type SpeculativeOutcome =
	| "hit"
	| "none"
	| "failed"
	| "stale"
	| "source-mismatch"
	| "plan-mismatch"
	| "output-mismatch"
	| "output-invalid"
	| "error";

export interface SpeculativeLookupResult {
	outcome: SpeculativeOutcome;
	output: TempFileHandle | null;
	sourceCondition?: VideoInputCondition;
	waitedMs: number;
}

function isDurationClose(actual: number, expected: number) {
	const tolerance =
		!Number.isFinite(expected) || expected <= 0
			? 0.5
			: Math.max(0.5, Math.min(5, expected * 0.01));
	return (
		Number.isFinite(actual) &&
		Number.isFinite(expected) &&
		Math.abs(actual - expected) <= tolerance
	);
}

// Takes the prefetch's encode for a process job when it read the same bytes
// the job downloaded and ran the encode the job would run first. Anything
// else leaves the job to encode as it always has.
export async function takeSpeculativeOutput(input: {
	lookup: PrefetchLookup;
	sourcePath: string;
	processingInputPath: string;
	metadata: VideoMetadata;
	options: VideoProcessingOptions & { maxOutputSeconds?: number };
	signal: AbortSignal;
	manifestTimeoutMs?: number;
}): Promise<SpeculativeLookupResult> {
	const manifestTimeoutMs =
		input.manifestTimeoutMs ?? MANIFEST_REQUEST_TIMEOUT_MS;
	const startedAt = performance.now();
	const result = (
		outcome: SpeculativeOutcome,
		output: TempFileHandle | null = null,
	): SpeculativeLookupResult => ({
		outcome,
		output,
		waitedMs: performance.now() - startedAt,
	});

	let manifest = await readManifest(
		input.lookup.manifestUrl,
		input.signal,
		manifestTimeoutMs,
	);
	while (
		manifest?.state === "running" &&
		Date.now() - manifest.heartbeatAt < HEARTBEAT_STALE_MS &&
		performance.now() - startedAt <
			(manifest.sourceComplete ? FINISH_WAIT_MS : SOURCE_COMPLETE_WAIT_MS)
	) {
		await sleep(MANIFEST_POLL_MS, undefined, { signal: input.signal });
		manifest = await readManifest(
			input.lookup.manifestUrl,
			input.signal,
			manifestTimeoutMs,
		);
	}
	if (!manifest) return result("none");
	if (manifest.state === "failed") return result("failed");
	if (manifest.state === "running") return result("stale");

	const [sourceEtag, plan] = await Promise.all([
		sourceEtagFromFile(input.sourcePath, manifest.partSizes),
		planSpeculativeProcess(
			input.processingInputPath,
			input.metadata,
			input.options,
			"<output>",
			input.signal,
		),
	]);
	if (sourceEtag !== manifest.sourceEtag) return result("source-mismatch");
	if (!plan || plan.key !== manifest.planKey) return result("plan-mismatch");

	const output = await createTempFile(".mp4");
	try {
		const response = await fetchMedia(input.lookup.outputUrl, {
			signal: AbortSignal.any([
				input.signal,
				AbortSignal.timeout(
					Math.max(
						OUTPUT_DOWNLOAD_MIN_MS,
						manifest.outputBytes / OUTPUT_DOWNLOAD_MIN_BYTES_PER_MS,
					),
				),
			]),
		});
		if (!response.ok || !response.body) {
			await response.body?.cancel();
			await output.cleanup();
			return result("output-mismatch");
		}
		const writer = file(output.path).writer();
		const hash = createHash("sha256");
		let bytes = 0;
		try {
			for await (const chunk of response.body) {
				hash.update(chunk);
				bytes += chunk.byteLength;
				if (bytes > manifest.outputBytes) break;
				writer.write(chunk);
			}
		} finally {
			await writer.end();
		}
		if (
			bytes !== manifest.outputBytes ||
			hash.digest("hex") !== manifest.outputSha256
		) {
			await output.cleanup();
			return result("output-mismatch");
		}
		const encoded = await probeVideoFile(output.path);
		const sourceSeconds =
			input.metadata.duration > 0
				? input.metadata.duration
				: (input.metadata.timestampSpan ?? 0);
		if (
			encoded.videoCodec !== "h264" ||
			sourceHasAudio(encoded) !== sourceHasAudio(input.metadata) ||
			(sourceSeconds > 0 &&
				!isDurationClose(encoded.duration, sourceSeconds)) ||
			(plan.maxOutputSeconds !== null &&
				encoded.duration > plan.maxOutputSeconds)
		) {
			await output.cleanup();
			return result("output-invalid");
		}
		return {
			...result("hit", output),
			sourceCondition: manifest.sourceCondition,
		};
	} catch (error) {
		await output.cleanup();
		throw error;
	}
}
