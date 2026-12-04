import { boundedBody, HttpError, response } from "./shared";

export interface FeedbackEnv {
	MEDIA: R2Bucket;
	FEEDBACK_SITES?: string;
	FEEDBACK_LIMIT?: RateLimit;
	FEEDBACK_SITE_LIMIT?: RateLimit;
}

export interface FeedbackRelay {
	workItem?: string;
	mailbox?: string;
	project?: string;
}

interface Site {
	key: string;
	name: string;
	origins: string[];
	retentionDays: number;
	relay?: FeedbackRelay;
}

interface Attachment {
	contentType: string;
	size: number;
	sha256: string;
}

interface RewindAttachment extends Attachment {
	rrweb: string;
	startedAt: number;
	endedAt: number;
	jsonBytes: number;
}

export interface FeedbackReport {
	schemaVersion: 1;
	id: string;
	site: string;
	origin: string;
	createdAt: number;
	expiresAt: number;
	note: string;
	evidence: Record<string, unknown>;
	screenshot: Attachment | null;
	voice: Attachment | null;
	rewind?: RewindAttachment | null;
	relay?: FeedbackRelay;
	recordedAt?: number;
}

export const LIMITS = {
	body: 16 * 1024 * 1024,
	note: 4000,
	evidence: 256 * 1024,
	screenshot: 4 * 1024 * 1024,
	voice: 6 * 1024 * 1024,
	rewind: 4 * 1024 * 1024,
	rewindJson: 24 * 1024 * 1024,
	rewindSpanMs: 15 * 60_000,
	events: 200,
};
const REWIND_HEAD =
	/^\{"schemaVersion":1,"kind":"rrweb","rrweb":"([0-9A-Za-z.+-]{1,32})","startedAt":(\d{1,15}),"endedAt":(\d{1,15}),"events":\[\{"type":4,/;
const KEY = /^wf_pub_[A-Za-z0-9_-]{12,64}$/;
const WORK_ITEM =
	/^(?:[a-z][a-z0-9_-]{0,31}:)?[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/;
const MAILBOX =
	/^(?:machine:[A-Za-z0-9][A-Za-z0-9._-]{0,63}|human:[A-Za-z0-9][A-Za-z0-9._-]{0,63}|[A-Za-z0-9][A-Za-z0-9._-]{0,63}\/[a-z0-9]{8})$/;
const PROJECT = /^[a-z0-9][a-z0-9_-]{0,31}(?:\/[a-z0-9][a-z0-9_-]{0,31})?$/;
// biome-ignore lint/suspicious/noControlCharactersInRegex: refusing control characters is the point
const CONTROL = /[\u0000-\u001f\u007f-\u009f\u202a-\u202e\u2066-\u2069]/;
export const ID = /^\d{13}-[a-f0-9]{16}$/;
const LIST = "feedback-index/v1/";
const PENDING = "feedback-pending/v1/";
const prefix = (id: string) => `feedback/v1/${id}/`;
const tombstone = (id: string) => `feedback-tombstones/v1/${id}`;
const SCREENSHOT_TYPES: Record<string, (bytes: Uint8Array) => boolean> = {
	"image/jpeg": (b) => b[0] === 0xff && b[1] === 0xd8 && b[2] === 0xff,
	"image/png": (b) =>
		[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a].every(
			(v, i) => b[i] === v,
		),
	"image/webp": (b) => ascii(b, 0, 4) === "RIFF" && ascii(b, 8, 12) === "WEBP",
};
export const VOICE_TYPES: Record<string, (bytes: Uint8Array) => boolean> = {
	"audio/webm": (b) => [0x1a, 0x45, 0xdf, 0xa3].every((v, i) => b[i] === v),
	"audio/mp4": (b) => ascii(b, 4, 8) === "ftyp",
	"audio/ogg": (b) => ascii(b, 0, 4) === "OggS",
	"audio/aac": (b) => b[0] === 0xff && ((b[1] ?? 0) & 0xf6) === 0xf0,
	"audio/mpeg": (b) =>
		ascii(b, 0, 3) === "ID3" ||
		(b[0] === 0xff && ((b[1] ?? 0) & 0xe0) === 0xe0),
};

function ascii(bytes: Uint8Array, start: number, end: number): string {
	return String.fromCharCode(...bytes.subarray(start, end));
}

export async function digest(bytes: ArrayBuffer | Uint8Array): Promise<string> {
	return Array.from(
		new Uint8Array(await crypto.subtle.digest("SHA-256", bytes)),
		(byte) => byte.toString(16).padStart(2, "0"),
	).join("");
}

function normalizeOrigin(value: unknown): string | null {
	if (typeof value !== "string") return null;
	try {
		const url = new URL(value);
		const local = ["localhost", "127.0.0.1", "[::1]"].includes(url.hostname);
		if (url.protocol !== "https:" && !(local && url.protocol === "http:"))
			return null;
		return url.origin === value.replace(/\/$/, "") ? url.origin : null;
	} catch {
		return null;
	}
}

export function parseSites(raw: string | undefined): Map<string, Site> {
	const sites = new Map<string, Site>();
	if (!raw) return sites;
	let value: unknown;
	try {
		value = JSON.parse(raw);
	} catch {
		throw new HttpError(503, "Feedback sites are misconfigured.");
	}
	if (!value || typeof value !== "object" || Array.isArray(value))
		throw new HttpError(503, "Feedback sites are misconfigured.");
	for (const [key, entry] of Object.entries(value as Record<string, unknown>)) {
		const site = entry as Record<string, unknown> | null;
		const origins = Array.isArray(site?.origins)
			? site.origins.map(normalizeOrigin)
			: [];
		const days = site?.retentionDays ?? 30;
		const relay = parseRelay(site?.relay);
		const name =
			(typeof site?.name === "string"
				? site.name.replace(new RegExp(CONTROL.source, "g"), "").trim()
				: ""
			).slice(0, 80) || key;
		if (
			relay === null ||
			!KEY.test(key) ||
			!origins.length ||
			origins.includes(null) ||
			!Number.isInteger(days) ||
			Number(days) < 1 ||
			Number(days) > 30
		)
			throw new HttpError(503, "Feedback sites are misconfigured.");
		sites.set(key, {
			key,
			name,
			origins: origins as string[],
			retentionDays: Number(days),
			...(relay ? { relay } : {}),
		});
	}
	return sites;
}

function parseRelay(value: unknown): FeedbackRelay | undefined | null {
	if (value === undefined) return undefined;
	if (typeof value !== "object" || value === null || Array.isArray(value))
		return null;
	const { workItem, mailbox, project } = value as Record<string, unknown>;
	const valid = (field: unknown, pattern: RegExp) =>
		field === undefined || (typeof field === "string" && pattern.test(field));
	if (
		(workItem === undefined && mailbox === undefined) ||
		!valid(workItem, WORK_ITEM) ||
		!valid(mailbox, MAILBOX) ||
		!valid(project, PROJECT)
	)
		return null;
	return {
		...(typeof workItem === "string" ? { workItem } : {}),
		...(typeof mailbox === "string" ? { mailbox } : {}),
		...(typeof project === "string" ? { project } : {}),
	};
}

function corsHeaders(origin: string): Headers {
	return new Headers({
		"Access-Control-Allow-Origin": origin,
		"Access-Control-Allow-Methods": "POST",
		"Access-Control-Max-Age": "600",
		Vary: "Origin",
	});
}

function withCors(result: Response, origin: string | null): Response {
	if (!origin) return result;
	const copy = new Response(result.body, result);
	for (const [name, value] of corsHeaders(origin))
		copy.headers.set(name, value);
	return copy;
}

const stripQuery = (value: unknown) =>
	typeof value === "string"
		? value.split(/[?#]/, 1)[0]?.slice(0, 300)
		: undefined;

function evidenceOf(text: string): Record<string, unknown> {
	let value: unknown;
	try {
		value = JSON.parse(text);
	} catch {
		throw new HttpError(400, "Feedback evidence must be JSON.");
	}
	if (!value || typeof value !== "object" || Array.isArray(value))
		throw new HttpError(400, "Feedback evidence must be a JSON object.");
	const evidence = value as Record<string, unknown>;
	if (evidence.schemaVersion !== 1)
		throw new HttpError(400, "Unsupported feedback evidence version.");
	const events = evidence.events ?? [];
	if (!Array.isArray(events) || events.length > LIMITS.events)
		throw new HttpError(400, "Too many feedback events.");
	evidence.route = stripQuery(evidence.route);
	evidence.events = events.map((event) => {
		if (!event || typeof event !== "object" || Array.isArray(event))
			throw new HttpError(400, "Invalid feedback event.");
		const copy = { ...(event as Record<string, unknown>) };
		for (const field of ["url", "request"])
			if (field in copy) copy[field] = stripQuery(copy[field]);
		return copy;
	});
	return evidence;
}

async function attachment(
	form: FormData,
	field: "screenshot" | "voice",
	types: Record<string, (bytes: Uint8Array) => boolean>,
	limit: number,
): Promise<{ bytes: Uint8Array; meta: Attachment } | null> {
	const value = form.get(field);
	if (value === null) return null;
	if (typeof value === "string")
		throw new HttpError(400, `The ${field} must be a file.`);
	const contentType = value.type.split(";")[0]?.trim().toLowerCase() ?? "";
	const check = types[contentType];
	if (!check) throw new HttpError(415, `Unsupported ${field} format.`);
	if (!value.size || value.size > limit)
		throw new HttpError(413, `The ${field} is too large.`);
	const bytes = new Uint8Array(await value.arrayBuffer());
	if (!check(bytes))
		throw new HttpError(415, `The ${field} does not match its format.`);
	return {
		bytes,
		meta: { contentType, size: bytes.byteLength, sha256: await digest(bytes) },
	};
}

async function inflate(
	bytes: Uint8Array,
): Promise<{ head: string; tail: string; size: number }> {
	const body = new Response(bytes).body;
	if (!body) throw new HttpError(415, "The rewind is not a valid recording.");
	const reader = body.pipeThrough(new DecompressionStream("gzip")).getReader();
	const head = new Uint8Array(512);
	let headSize = 0;
	let tail = new Uint8Array(0);
	let size = 0;
	try {
		for (;;) {
			const { value, done } = await reader.read();
			if (done) break;
			size += value.byteLength;
			if (size > LIMITS.rewindJson)
				throw new HttpError(413, "The rewind is too large.");
			if (headSize < head.length) {
				const take = value.subarray(0, head.length - headSize);
				head.set(take, headSize);
				headSize += take.byteLength;
			}
			tail = value.byteLength >= 2 ? value.slice(-2) : value.slice();
		}
	} catch (error) {
		if (error instanceof HttpError) throw error;
		throw new HttpError(415, "The rewind is not a valid recording.");
	} finally {
		reader.cancel().catch(() => {});
	}
	const decoder = new TextDecoder();
	return {
		head: decoder.decode(head.subarray(0, headSize)),
		tail: decoder.decode(tail),
		size,
	};
}

async function rewindPart(
	form: FormData,
): Promise<{ bytes: Uint8Array; meta: RewindAttachment } | null> {
	const value = form.get("rewind");
	if (value === null) return null;
	if (typeof value === "string")
		throw new HttpError(400, "The rewind must be a file.");
	const contentType = value.type.split(";")[0]?.trim().toLowerCase() ?? "";
	if (contentType !== "application/gzip")
		throw new HttpError(415, "Unsupported rewind format.");
	if (!value.size || value.size > LIMITS.rewind)
		throw new HttpError(413, "The rewind is too large.");
	const bytes = new Uint8Array(await value.arrayBuffer());
	if (bytes[0] !== 0x1f || bytes[1] !== 0x8b || bytes[2] !== 0x08)
		throw new HttpError(415, "The rewind does not match its format.");
	const { head, tail, size } = await inflate(bytes);
	const match = REWIND_HEAD.exec(head);
	const startedAt = Number(match?.[2]);
	const endedAt = Number(match?.[3]);
	if (
		!match ||
		tail !== "]}" ||
		!(endedAt >= startedAt) ||
		endedAt - startedAt > LIMITS.rewindSpanMs
	)
		throw new HttpError(415, "The rewind is not a valid recording.");
	return {
		bytes,
		meta: {
			contentType,
			size: bytes.byteLength,
			sha256: await digest(bytes),
			rrweb: match[1] ?? "",
			startedAt,
			endedAt,
			jsonBytes: size,
		},
	};
}

function reportId(now: number): string {
	const random = Array.from(crypto.getRandomValues(new Uint8Array(8)), (byte) =>
		byte.toString(16).padStart(2, "0"),
	).join("");
	return `${String(9_999_999_999_999 - now).padStart(13, "0")}-${random}`;
}

async function limited(
	env: FeedbackEnv,
	origin: string,
	request: Request,
): Promise<boolean> {
	const ip = request.headers.get("CF-Connecting-IP") ?? "unknown";
	const [visitor, whole] = await Promise.all([
		env.FEEDBACK_LIMIT?.limit({ key: `${origin} ${ip}` }),
		env.FEEDBACK_SITE_LIMIT?.limit({ key: origin }),
	]);
	return visitor?.success === false || whole?.success === false;
}

async function submit(
	request: Request,
	env: FeedbackEnv,
	sites: Map<string, Site>,
	origin: string,
): Promise<Response> {
	if (
		!/^multipart\/form-data;/i.test(request.headers.get("Content-Type") ?? "")
	)
		throw new HttpError(415, "Feedback must be sent as multipart form data.");
	const declared = Number(request.headers.get("Content-Length") ?? 0);
	if (declared > LIMITS.body)
		throw new HttpError(413, "Feedback exceeds the allowed size.");
	const body = await boundedBody(request, LIMITS.body);
	let form: FormData;
	try {
		form = await new Response(body, {
			headers: { "Content-Type": request.headers.get("Content-Type") ?? "" },
		}).formData();
	} catch {
		throw new HttpError(400, "Feedback form could not be read.");
	}
	const key = form.get("key");
	const site = typeof key === "string" ? sites.get(key) : undefined;
	if (!site || !site.origins.includes(origin))
		throw new HttpError(403, "This site may not send feedback here.");
	const note = form.get("note") ?? "";
	const evidenceText = form.get("evidence");
	if (typeof note !== "string" || note.length > LIMITS.note)
		throw new HttpError(400, `Notes are limited to ${LIMITS.note} characters.`);
	if (typeof evidenceText !== "string" || evidenceText.length > LIMITS.evidence)
		throw new HttpError(400, "Feedback evidence is missing or too large.");
	const evidence = evidenceOf(evidenceText);
	const screenshot = await attachment(
		form,
		"screenshot",
		SCREENSHOT_TYPES,
		LIMITS.screenshot,
	);
	const voice = await attachment(form, "voice", VOICE_TYPES, LIMITS.voice);
	if (!note.trim() && !screenshot && !voice)
		throw new HttpError(400, "Add a note, screenshot or voice memo.");
	const rewind = await rewindPart(form);
	const now = Date.now();
	const id = reportId(now);
	const report: FeedbackReport = {
		schemaVersion: 1,
		id,
		site: site.name,
		origin,
		createdAt: now,
		expiresAt: now + site.retentionDays * 86_400_000,
		note: note.trim(),
		evidence,
		screenshot: screenshot?.meta ?? null,
		voice: voice?.meta ?? null,
		rewind: rewind?.meta ?? null,
		...(site.relay ? { relay: site.relay } : {}),
	};
	for (const [name, part] of [
		["screenshot", screenshot],
		["voice", voice],
		["rewind", rewind],
	] as const)
		if (part)
			await env.MEDIA.put(`${prefix(id)}${name}`, part.bytes, {
				httpMetadata: { contentType: part.meta.contentType },
				customMetadata: { sha256: part.meta.sha256 },
			});
	await env.MEDIA.put(`${prefix(id)}report.json`, JSON.stringify(report), {
		httpMetadata: { contentType: "application/json" },
	});
	const entry = {
		customMetadata: {
			site: site.name,
			createdAt: String(now),
			expiresAt: String(report.expiresAt),
			route: String(evidence.route ?? "").slice(0, 200),
			preview: report.note.slice(0, 160),
			screenshot: screenshot ? "1" : "0",
			voice: voice ? "1" : "0",
			rewind: rewind ? "1" : "0",
			...(site.relay ? { relay: "1" } : {}),
		},
	};
	await env.MEDIA.put(`${LIST}${id}`, "", entry);
	if (site.relay) await env.MEDIA.put(`${PENDING}${id}`, "", entry);
	return response({ id }, 201);
}

async function live(bucket: R2Bucket, id: string): Promise<FeedbackReport> {
	if (await bucket.head(tombstone(id)))
		throw new HttpError(404, "Feedback unavailable.");
	const object = await bucket.get(`${prefix(id)}report.json`);
	if (!object) throw new HttpError(404, "Feedback unavailable.");
	const report = await object.json<FeedbackReport>();
	if (report.expiresAt <= Date.now())
		throw new HttpError(404, "Feedback unavailable.");
	return report;
}

function summary(key: string, meta: Record<string, string>) {
	return {
		id: key.slice(key.lastIndexOf("/") + 1),
		site: meta.site ?? "",
		createdAt: Number(meta.createdAt),
		expiresAt: Number(meta.expiresAt),
		route: meta.route ?? "",
		preview: meta.preview ?? "",
		screenshot: meta.screenshot === "1",
		voice: meta.voice === "1",
		rewind: meta.rewind === "1",
	};
}

// Pending reports have their own prefix, removed when a report is recorded, so
// the relay pages through only what still waits rather than the whole history.
async function list(
	bucket: R2Bucket,
	cursor: string | undefined,
	state: string | null,
): Promise<Response> {
	if (state !== null && !["pending", "recorded", "all"].includes(state))
		throw new HttpError(400, "Use state=pending, recorded or all.");
	const page = await bucket.list({
		prefix: state === "pending" ? PENDING : LIST,
		cursor,
		limit: 50,
		include: ["customMetadata"],
	});
	const now = Date.now();
	const live = page.objects.filter(
		(object) =>
			Number(object.customMetadata?.expiresAt) > now &&
			(state !== "recorded" || object.customMetadata?.relay === "1"),
	);
	const kept =
		state === "recorded"
			? (
					await Promise.all(
						live.map(async (object) =>
							(await bucket.head(`${PENDING}${object.key.slice(LIST.length)}`))
								? undefined
								: object,
						),
					)
				).filter((object) => object !== undefined)
			: live;
	return response({
		reports: kept.map((object) => ({
			...summary(object.key, object.customMetadata ?? {}),
			...(state === "pending" || state === "recorded" ? { state } : {}),
		})),
		...(page.truncated ? { cursor: page.cursor } : {}),
	});
}

async function markRecorded(bucket: R2Bucket, id: string): Promise<Response> {
	if (await bucket.head(tombstone(id)))
		throw new HttpError(404, "Feedback unavailable.");
	const object = await bucket.get(`${prefix(id)}report.json`);
	if (!object) throw new HttpError(404, "Feedback unavailable.");
	const report = await object.json<FeedbackReport>();
	if (report.expiresAt <= Date.now())
		throw new HttpError(404, "Feedback unavailable.");
	if (!report.relay)
		throw new HttpError(409, "This report's site does not relay reports.");
	let recorded = report;
	if (report.recordedAt === undefined) {
		recorded = { ...report, recordedAt: Date.now() };
		const written = await bucket.put(
			`${prefix(id)}report.json`,
			JSON.stringify(recorded),
			{
				httpMetadata: { contentType: "application/json" },
				onlyIf: { etagMatches: object.etag },
			},
		);
		if (!written)
			throw new HttpError(409, "The report changed meanwhile. Try again.");
	}
	await bucket.delete(`${PENDING}${id}`);
	return response(recorded);
}

async function remove(bucket: R2Bucket, id: string): Promise<Response> {
	await bucket.put(tombstone(id), "deleted");
	await bucket.delete([
		`${LIST}${id}`,
		`${PENDING}${id}`,
		`${prefix(id)}report.json`,
		`${prefix(id)}screenshot`,
		`${prefix(id)}voice`,
		`${prefix(id)}rewind`,
	]);
	return new Response(null, { status: 204 });
}

export async function feedback(
	request: Request,
	env: FeedbackEnv,
	authorizeOwner: () => Promise<string>,
): Promise<Response> {
	const url = new URL(request.url);
	const suffix = url.pathname.slice("/api/v1/feedback".length);
	const requestOrigin = request.headers.get("Origin");
	if (!suffix && (request.method === "POST" || request.method === "OPTIONS")) {
		const sites = parseSites(env.FEEDBACK_SITES);
		const allowed =
			requestOrigin !== null &&
			[...sites.values()].some((site) => site.origins.includes(requestOrigin));
		if (!allowed)
			throw new HttpError(403, "This site may not send feedback here.");
		if (request.method === "OPTIONS")
			return new Response(null, {
				status: 204,
				headers: corsHeaders(requestOrigin),
			});
		try {
			if (await limited(env, requestOrigin, request))
				throw new HttpError(
					429,
					"Too much feedback from this browser. Try again in a minute.",
				);
			return withCors(
				await submit(request, env, sites, requestOrigin),
				requestOrigin,
			);
		} catch (error) {
			if (error instanceof HttpError)
				return withCors(
					response({ error: error.message }, error.status),
					requestOrigin,
				);
			throw error;
		}
	}
	await authorizeOwner();
	if (!suffix || suffix === "/") {
		if (request.method !== "GET")
			throw new HttpError(405, "Method not allowed.");
		return list(
			env.MEDIA,
			url.searchParams.get("cursor") ?? undefined,
			url.searchParams.get("state"),
		);
	}
	const match = /^\/([^/]+)(?:\/(screenshot|voice|rewind|recorded))?$/.exec(
		suffix,
	);
	const id = match?.[1] ?? "";
	if (!match || !ID.test(id)) throw new HttpError(404, "Feedback unavailable.");
	if (match[2] === "recorded") {
		if (request.method !== "POST")
			throw new HttpError(405, "Method not allowed.");
		return markRecorded(env.MEDIA, id);
	}
	const part = match[2] as "screenshot" | "voice" | "rewind" | undefined;
	if (request.method === "DELETE" && !part) return remove(env.MEDIA, id);
	if (request.method !== "GET") throw new HttpError(405, "Method not allowed.");
	const report = await live(env.MEDIA, id);
	if (!part) return response(report);
	const meta = report[part];
	const object = meta ? await env.MEDIA.get(`${prefix(id)}${part}`) : null;
	if (!meta || !object)
		throw new HttpError(404, "Feedback attachment unavailable.");
	return new Response(object.body, {
		headers: {
			"Content-Type": meta.contentType,
			"Content-Length": String(object.size),
			"Content-Disposition": "attachment",
			"X-Content-SHA256": meta.sha256,
		},
	});
}
