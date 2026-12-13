import { createHash } from "node:crypto";
import { setTimeout as sleep } from "node:timers/promises";
import { fetchMedia } from "./media-transfer";

export interface ProgressiveSourcePart {
	partNumber: number;
	etag: string;
	size: number;
}

export interface ProgressiveSourceResult {
	parts: ProgressiveSourcePart[];
	totalBytes: number;
	objectEtag: string;
}

export class ProgressiveSourceUnavailableError extends Error {
	constructor(readonly reason: string) {
		super(`Progressive source unavailable: ${reason}`);
		this.name = "ProgressiveSourceUnavailableError";
	}
}

export interface ReadProgressiveSourceOptions {
	partUrls: readonly string[];
	onPart: (bytes: Uint8Array, part: ProgressiveSourcePart) => Promise<void>;
	signal: AbortSignal;
	maxBytes: number;
	maxPartBytes?: number;
	pollIntervalMs?: number;
	idleTimeoutMs?: number;
}

const DEFAULT_POLL_INTERVAL_MS = 500;
// Browser recorders upload 5 to 16 MiB parts; anything far larger is not a
// recording part and is never read into memory.
const DEFAULT_MAX_PART_BYTES = 64 * 1024 * 1024;
const DEFAULT_IDLE_TIMEOUT_MS = 15 * 60_000;
const UPLOAD_STATUS_HEADER = "x-amz-multipart-upload-status";

// S3 names a multipart object after the MD5 of its parts' MD5s, so the parts
// read here can be matched to the finished object by its ETag alone.
export function multipartObjectEtag(
	parts: readonly Pick<ProgressiveSourcePart, "etag">[],
): string {
	const digests = parts.map((part) => {
		const hex = part.etag.replace(/^"|"$/g, "");
		if (!/^[0-9a-f]{32}$/i.test(hex))
			throw new ProgressiveSourceUnavailableError("part ETag is not an MD5");
		return Buffer.from(hex, "hex");
	});
	const digest = createHash("md5").update(Buffer.concat(digests)).digest("hex");
	return `"${digest}-${parts.length}"`;
}

async function s3ErrorCode(response: Response): Promise<string> {
	const body = await response.text().catch(() => "");
	return body.match(/<Code>([^<]+)<\/Code>/)?.[1] ?? `HTTP ${response.status}`;
}

async function readPart(
	response: Response,
	limit: number,
): Promise<Uint8Array> {
	const declared = Number(response.headers.get("content-length"));
	if (Number.isFinite(declared) && declared > limit) {
		await response.body?.cancel();
		throw new ProgressiveSourceUnavailableError("part too large");
	}
	if (!response.body) return new Uint8Array();
	const chunks: Uint8Array[] = [];
	let size = 0;
	for await (const chunk of response.body) {
		size += chunk.byteLength;
		if (size > limit) {
			await response.body.cancel().catch(() => {});
			throw new ProgressiveSourceUnavailableError("part too large");
		}
		chunks.push(chunk);
	}
	const bytes = new Uint8Array(size);
	let offset = 0;
	for (const chunk of chunks) {
		bytes.set(chunk, offset);
		offset += chunk.byteLength;
	}
	return bytes;
}

async function uploadCompletedAfter(
	url: string,
	signal: AbortSignal,
): Promise<boolean> {
	const response = await fetchMedia(url, {
		headers: { Range: "bytes=0-0" },
		signal,
	});
	if (response.ok) {
		await response.body?.cancel();
		return response.headers.get(UPLOAD_STATUS_HEADER) === "COMPLETED";
	}
	throw new ProgressiveSourceUnavailableError(await s3ErrorCode(response));
}

export async function readProgressiveSource(
	options: ReadProgressiveSourceOptions,
): Promise<ProgressiveSourceResult> {
	const pollIntervalMs = options.pollIntervalMs ?? DEFAULT_POLL_INTERVAL_MS;
	const idleTimeoutMs = options.idleTimeoutMs ?? DEFAULT_IDLE_TIMEOUT_MS;
	const parts: ProgressiveSourcePart[] = [];
	let totalBytes = 0;
	let completed = false;
	let lastPartAt = performance.now();

	while (true) {
		options.signal.throwIfAborted();
		const partNumber = parts.length + 1;
		const url = options.partUrls[partNumber - 1];
		if (!url) {
			if (completed) break;
			throw new ProgressiveSourceUnavailableError("more parts than URLs");
		}
		const response = await fetchMedia(url, { signal: options.signal });
		if (response.ok) {
			const etag = response.headers.get("etag");
			if (!etag) {
				await response.body?.cancel();
				throw new ProgressiveSourceUnavailableError("part has no ETag");
			}
			const bytes = await readPart(
				response,
				Math.min(
					options.maxPartBytes ?? DEFAULT_MAX_PART_BYTES,
					options.maxBytes - totalBytes,
				),
			);
			const digest = createHash("md5").update(bytes).digest("hex");
			if (`"${digest}"` !== etag)
				throw new ProgressiveSourceUnavailableError(
					"part ETag does not match its bytes",
				);
			totalBytes += bytes.byteLength;
			if (totalBytes > options.maxBytes)
				throw new ProgressiveSourceUnavailableError("source too large");
			const part = { partNumber, etag, size: bytes.byteLength };
			await options.onPart(bytes, part);
			parts.push(part);
			lastPartAt = performance.now();
			if (response.headers.get(UPLOAD_STATUS_HEADER) === "COMPLETED")
				completed = true;
			continue;
		}

		const code = await s3ErrorCode(response);
		if (response.status !== 404 || code !== "NoSuchPart")
			throw new ProgressiveSourceUnavailableError(code);
		if (completed) break;
		const previous = options.partUrls[partNumber - 2];
		if (previous && (await uploadCompletedAfter(previous, options.signal)))
			break;
		if (performance.now() - lastPartAt > idleTimeoutMs)
			throw new ProgressiveSourceUnavailableError("no new part");
		await sleep(pollIntervalMs, undefined, { signal: options.signal });
	}

	if (parts.length === 0)
		throw new ProgressiveSourceUnavailableError("upload has no parts");
	return { parts, totalBytes, objectEtag: multipartObjectEtag(parts) };
}
