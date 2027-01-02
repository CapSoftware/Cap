import "server-only";

import { createHash } from "node:crypto";
import type { IncomingMessage } from "node:http";
import { request as httpRequest } from "node:http";
import { request as httpsRequest } from "node:https";
import { Transform } from "node:stream";
import { pipeline } from "node:stream/promises";
import {
	callAgentApi,
	isIdempotencyKey,
	McpAgentApiError,
	type McpAgentCaller,
} from "./mcp-agent-api";
import {
	accountIsPro,
	dropImportRecord,
	finishImportRecord,
	importLeaseMs,
	readImportRecord,
	renewImportRecord,
	startImportRecord,
} from "./mcp-upload-guard";
import {
	isMediaServerConfigured,
	probeVideoViaMediaServer,
} from "./media-client";
import { isPublicHttpsUrl, openPublicHttps } from "./public-https";
import { isRateLimited, RATE_LIMIT_IDS } from "./rate-limit";

export const maxImportBytes = 500 * 1024 * 1024;
const importTimeoutMs = 240_000;

type UploadTarget = {
	type: string;
	url: string;
	headers?: Record<string, string>;
};

const invalid = (message: string) =>
	new McpAgentApiError(400, "INVALID_REQUEST", message);

const cannotDownload = () =>
	invalid(
		"Cap could not download that link. Use a public HTTPS link to an MP4 file.",
	);

const tooMany = () =>
	new McpAgentApiError(
		429,
		"RATE_LIMITED",
		"Too many uploads and imports right now. Try again later.",
	);

const cannotCheckLength = () =>
	new McpAgentApiError(
		503,
		"TRY_AGAIN",
		"Cap could not check this video's length just now. Try the import again in a minute.",
	);

export const limitVideoUploads = async (caller: McpAgentCaller) => {
	if (
		await isRateLimited(RATE_LIMIT_IDS.MCP_VIDEO_UPLOAD, {
			key: `mcp-video-upload:${caller.userId}`,
			headers: caller.headers,
		})
	)
		throw tooMany();
};

const maxImportsPerUser = 2;
const maxImportsInFlight = 8;
const importsInFlight = new Map<string, number>();
let totalImportsInFlight = 0;

const holdImportSlot = (userId: string) => {
	const mine = importsInFlight.get(userId) ?? 0;
	if (mine >= maxImportsPerUser || totalImportsInFlight >= maxImportsInFlight)
		throw tooMany();
	importsInFlight.set(userId, mine + 1);
	totalImportsInFlight += 1;
	return () => {
		totalImportsInFlight -= 1;
		const left = (importsInFlight.get(userId) ?? 1) - 1;
		if (left > 0) importsInFlight.set(userId, left);
		else importsInFlight.delete(userId);
	};
};

export const probeRetryDelayMs = { value: 1_500 };

// The duration only lets a Free account pass the plan check before the upload;
// completion measures the stored file either way. A probe that cannot run is
// skipped instead of failing the import.
const probeSource = async (url: string) => {
	if (!isMediaServerConfigured()) return null;
	for (let attempt = 0; attempt < 2; attempt += 1) {
		if (attempt > 0)
			await new Promise((resolve) =>
				setTimeout(resolve, probeRetryDelayMs.value),
			);
		const probe = await probeVideoViaMediaServer(url, { maxRetries: 0 }).catch(
			() => null,
		);
		if (probe && Number.isFinite(probe.duration) && probe.duration > 0)
			return probe;
	}
	return null;
};

const fileNameFor = (url: string, fileName?: string) => {
	const named = fileName?.trim();
	if (named) return named.slice(0, 200);
	const last = new URL(url).pathname.split("/").filter(Boolean).at(-1);
	const decoded = last ? decodeURIComponent(last) : "";
	return /\.mp4$/i.test(decoded) ? decoded.slice(0, 200) : "video.mp4";
};

const isVideoType = (value: string | undefined) => {
	const type = value?.split(";")[0]?.trim().toLowerCase();
	return (
		!type ||
		type === "video/mp4" ||
		type === "application/mp4" ||
		type === "application/octet-stream" ||
		type === "binary/octet-stream"
	);
};

const streamableTargets = new Set(["put", "driveResumable"]);

// Removes a recording this import created when its file cannot be sent, so no
// empty recording is left behind. The user approved creating it in this call.
const removeCreated = (caller: McpAgentCaller, id: string) =>
	callAgentApi(
		{ ...caller, scopes: [...caller.scopes, "caps:delete"] },
		["caps:delete"],
		"DELETE",
		`/caps/${encodeURIComponent(id)}`,
		{ confirmed: true },
	).catch(() => undefined);

const putStream = (
	target: UploadTarget,
	source: IncomingMessage,
	length: number,
) =>
	new Promise<void>((resolve, reject) => {
		const url = new URL(target.url);
		const send = url.protocol === "https:" ? httpsRequest : httpRequest;
		const put = send(
			url,
			{
				method: "PUT",
				headers: {
					...target.headers,
					"Content-Length": String(length),
					// Google Drive takes the whole file in one request of a resumable session.
					...(target.type === "driveResumable"
						? { "Content-Range": `bytes 0-${length - 1}/${length}` }
						: {}),
				},
			},
			(response) => {
				response.resume();
				const status = response.statusCode ?? 0;
				if (status >= 200 && status < 300) resolve();
				else reject(new Error(`Upload failed with ${status}`));
			},
		);
		put.on("error", reject);
		let sent = 0;
		const limit = new Transform({
			transform(chunk: Buffer, _encoding, done) {
				sent += chunk.length;
				if (sent > length) done(new Error("Source sent more than it declared"));
				else done(null, chunk);
			},
		});
		pipeline(source, limit, put).catch(reject);
	});

type ImportResult = {
	id: string;
	shareUrl: string;
	bytes: number;
	processing: string;
	replayed?: boolean;
};

type ImportInput = {
	url: string;
	fileName?: string;
	title?: string;
	organizationId?: string;
	folderId?: string;
	idempotencyKey?: unknown;
};

export const importRequestHash = (userId: string, input: ImportInput) =>
	createHash("sha256")
		.update(
			JSON.stringify([
				userId,
				input.url,
				input.fileName ?? null,
				input.title ?? null,
				input.organizationId ?? null,
				input.folderId ?? null,
			]),
		)
		.digest("hex");

export const importVideoFromUrl = async (
	caller: McpAgentCaller,
	input: ImportInput,
): Promise<ImportResult> => {
	if (!isPublicHttpsUrl(input.url)) throw cannotDownload();
	if (input.idempotencyKey === undefined) return runImport(caller, input);
	if (!isIdempotencyKey(input.idempotencyKey))
		throw invalid(
			"idempotencyKey must be 8 to 128 letters, digits, dots, dashes or underscores",
		);
	const key = input.idempotencyKey;
	const requestHash = importRequestHash(caller.userId, input);
	const existing = await readImportRecord(caller.userId, key);
	if (existing) {
		if (existing.requestHash !== requestHash)
			throw new McpAgentApiError(
				409,
				"IDEMPOTENCY_CONFLICT",
				"Idempotency key was already used for a different request",
			);
		if (existing.state === "complete")
			return { ...(existing.response as ImportResult), replayed: true };
		throw stillRunning(existing.response);
	}
	const owner = await startImportRecord(caller.userId, key, requestHash);
	if (!owner) throw stillRunning(null);
	const lease = new AbortController();
	const keep = async (response?: unknown) => {
		const held = await renewImportRecord(owner, response).catch(() => true);
		if (!held) lease.abort();
	};
	const renew = setInterval(() => void keep(), importLeaseMs / 3);
	try {
		const result = await runImport(caller, input, lease.signal, (created) =>
			keep(created),
		);
		if (!(await finishImportRecord(owner, result))) throw superseded();
		return result;
	} catch (error) {
		if (lease.signal.aborted) throw superseded();
		await dropImportRecord(owner).catch(() => undefined);
		throw error;
	} finally {
		clearInterval(renew);
	}
};

const superseded = () =>
	new McpAgentApiError(
		409,
		"CONFLICT",
		"This import was superseded by a newer attempt with the same idempotencyKey.",
	);

const stillRunning = (started: unknown) => {
	const id =
		started && typeof (started as { id?: unknown }).id === "string"
			? (started as { id: string }).id
			: null;
	return new McpAgentApiError(
		409,
		"CONFLICT",
		id
			? `An import with this idempotencyKey is still running as recording ${id}. Check it with caps_get or caps_status.`
			: "An import with this idempotencyKey is still starting. Try again in a minute.",
	);
};

const runImport = async (
	caller: McpAgentCaller,
	input: ImportInput,
	signal?: AbortSignal,
	onCreated?: (created: { id: string; shareUrl: string }) => Promise<unknown>,
): Promise<ImportResult> => {
	await limitVideoUploads(caller);
	const release = holdImportSlot(caller.userId);
	try {
		const pro = await accountIsPro(caller.userId);
		if (!pro && !isMediaServerConfigured()) throw cannotCheckLength();
		const opened = await openPublicHttps(input.url, {
			timeoutMs: importTimeoutMs,
			accept: "video/mp4,application/octet-stream;q=0.9,*/*;q=0.1",
		});
		if (!opened) throw cannotDownload();
		const { response, close } = opened;
		const stop = () => close();
		signal?.addEventListener("abort", stop, { once: true });
		try {
			if (signal?.aborted) throw superseded();
			const length = Number(response.headers["content-length"]);
			if (!Number.isSafeInteger(length) || length <= 0)
				throw invalid("The link must report its file size.");
			if (length > maxImportBytes)
				throw invalid("Imports can be up to 500 MB. Use caps_upload_start.");
			if (!isVideoType(response.headers["content-type"]))
				throw invalid("The link must point to an MP4 video.");
			const probe = pro ? null : await probeSource(input.url);
			if (!pro && !probe) throw cannotCheckLength();
			const created = await callAgentApi<{
				id: string;
				shareUrl: string;
				rawFileKey: string;
				upload: UploadTarget;
			}>(caller, ["caps:read", "caps:upload"], "POST", "/uploads", {
				body: {
					fileName: fileNameFor(input.url, input.fileName),
					contentType: "video/mp4",
					contentLength: length,
					...(probe
						? {
								durationSeconds: probe.duration,
								...(probe.width > 0 ? { width: probe.width } : {}),
								...(probe.height > 0 ? { height: probe.height } : {}),
								...(probe.fps > 0 ? { fps: probe.fps } : {}),
							}
						: {}),
					...(input.title ? { title: input.title } : {}),
					...(input.organizationId
						? { organizationId: input.organizationId }
						: {}),
					...(input.folderId ? { folderId: input.folderId } : {}),
				},
				confirmed: true,
				idempotencyKey: input.idempotencyKey,
			});
			await onCreated?.({ id: created.id, shareUrl: created.shareUrl });
			if (!streamableTargets.has(created.upload.type)) {
				await removeCreated(caller, created.id);
				throw invalid("This organization's storage does not accept imports.");
			}
			await putStream(created.upload, response, length);
			if (signal?.aborted) throw superseded();
			const completed = await callAgentApi<{ processing: string }>(
				caller,
				["caps:read", "caps:upload"],
				"POST",
				`/uploads/${encodeURIComponent(created.id)}/complete`,
				{
					body: { rawFileKey: created.rawFileKey, contentLength: length },
					confirmed: true,
				},
			);
			return {
				id: created.id,
				shareUrl: created.shareUrl,
				bytes: length,
				processing: completed.processing,
			};
		} finally {
			signal?.removeEventListener("abort", stop);
			close();
		}
	} finally {
		release();
	}
};
