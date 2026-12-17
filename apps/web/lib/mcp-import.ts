import "server-only";

import type { IncomingMessage } from "node:http";
import { request as httpRequest } from "node:http";
import { request as httpsRequest } from "node:https";
import { Transform } from "node:stream";
import { pipeline } from "node:stream/promises";
import { AGENT_UPLOAD_PLAN_LIMIT_MESSAGE } from "./agent-upload-entitlement";
import {
	callAgentApi,
	McpAgentApiError,
	type McpAgentCaller,
} from "./mcp-agent-api";
import {
	isMediaServerConfigured,
	probeVideoViaMediaServer,
} from "./media-client";
import { openPublicHttps } from "./public-https";

export const maxImportBytes = 500 * 1024 * 1024;
const importTimeoutMs = 240_000;

type UploadTarget = {
	type: string;
	url: string;
	headers?: Record<string, string>;
};

const invalid = (message: string) =>
	new McpAgentApiError(400, "INVALID_REQUEST", message);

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
				headers: { ...target.headers, "Content-Length": String(length) },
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

export const importVideoFromUrl = async (
	caller: McpAgentCaller,
	input: {
		url: string;
		fileName?: string;
		title?: string;
		organizationId?: string;
		folderId?: string;
		idempotencyKey?: unknown;
	},
) => {
	const opened = await openPublicHttps(input.url, {
		timeoutMs: importTimeoutMs,
		accept: "video/mp4,application/octet-stream;q=0.9,*/*;q=0.1",
	});
	if (!opened)
		throw invalid(
			"Cap could not download that link. Use a public HTTPS link to an MP4 file.",
		);
	const { response, close } = opened;
	try {
		const length = Number(response.headers["content-length"]);
		if (!Number.isSafeInteger(length) || length <= 0)
			throw invalid("The link must report its file size.");
		if (length > maxImportBytes)
			throw invalid("Imports can be up to 500 MB. Use caps_upload_start.");
		if (!isVideoType(response.headers["content-type"]))
			throw invalid("The link must point to an MP4 video.");
		const probe = await probeSource(input.url);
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
		}).catch((error: unknown) => {
			if (
				!probe &&
				error instanceof McpAgentApiError &&
				error.code === "FORBIDDEN" &&
				error.message === AGENT_UPLOAD_PLAN_LIMIT_MESSAGE
			)
				throw new McpAgentApiError(
					503,
					"TRY_AGAIN",
					"Cap could not check this video's length just now. Try the import again in a minute.",
				);
			throw error;
		});
		if (created.upload.type !== "put")
			throw invalid("This organization's storage does not accept imports.");
		await putStream(created.upload, response, length);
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
		close();
	}
};
