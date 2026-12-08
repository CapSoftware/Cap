import { allowedOrigin, cleanText, withCors } from "./answers";
import { digest, VOICE_TYPES } from "./feedback";
import {
	bearer,
	boundedBody,
	equal,
	HttpError,
	hash,
	response,
} from "./shared";

export interface CommentBinding {
	workItem: string;
	project?: string;
	contact: string;
}

export interface CommentAuthor {
	by?: string;
	contact?: string;
}

export interface CommentSpace {
	slug: string;
	version: number;
	publishedAt: number;
}

export interface CommentShare {
	id: string;
	ready: boolean;
	comments?: CommentBinding;
	answerHash?: string;
	space?: CommentSpace;
	film?: true;
	authorize?: (token: string) => Promise<CommentAuthor | undefined>;
}

interface Voice {
	contentType: string;
	size: number;
	sha256: string;
}

interface Comment {
	shareId: string;
	id: string;
	anchor: string;
	text?: string;
	voice?: Voice;
	createdAt: number;
	workItem: string;
	project?: string;
	contact: string;
	recordedAt?: number;
	space?: string;
	version?: number;
	by?: string;
	reply?: string;
	addressedAt?: number;
}

type CommentEnv = { MEDIA: R2Bucket; COMMENT_LIMIT?: RateLimit };

export const COMMENT_LIMITS = {
	text: 4000,
	voice: 3 * 1024 * 1024,
	perShare: 200,
	// A space counts only the comments still waiting for a reply, so a long-
	// lived space keeps taking comments as they are answered; the ceiling caps
	// everything it holds, answered or not, against a flood.
	waitingPerSpace: 200,
	spaceCeiling: 2000,
	list: 40,
	reply: 4000,
};
const BODY_LIMIT = COMMENT_LIMITS.voice + 64 * 1024;
const WORK_ITEM =
	/^(?:[a-z][a-z0-9_-]{0,31}:)?[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/;
const PROJECT = /^[a-z0-9][a-z0-9_-]{0,31}(?:\/[a-z0-9][a-z0-9_-]{0,31})?$/;
const CONTACT_LIMIT = 80;
export const ANCHOR = /^[A-Za-z0-9][A-Za-z0-9 :#._/()-]{0,79}$/;
// A note on a film: the version the viewer showed, seconds into it, and
// optionally the spot on the picture as fractions of its width and height
// from the top left (letterbox bars excluded).
export const FILM_ANCHOR =
	/^(?:general|v:([1-9]\d{0,5}) t:\d{1,5}\.\d{2}(?: x:(?:0\.\d{3}|1\.000) y:(?:0\.\d{3}|1\.000))?)$/;
const SHARE_ID = /^[a-f0-9-]{36}$/;
export const COMMENT_ID = /^\d{13}-[a-f0-9]{16}$/;
const COMMENT_KEY = /^comments\/[a-f0-9-]{36}\/\d{13}-[a-f0-9]{16}\.json$/;

const objectKey = (shareId: string, id: string) =>
	`comments/${shareId}/${id}.json`;
const voiceKey = (shareId: string, id: string) =>
	`comment-voice/${shareId}/${id}`;

export function parseCommentBinding(value: unknown): CommentBinding {
	const invalid = () =>
		new HttpError(
			400,
			`Comments need a workItem (a zm work item id), an optional project slug and a contact (one plain line of at most ${CONTACT_LIMIT} characters).`,
		);
	if (typeof value !== "object" || value === null || Array.isArray(value))
		throw invalid();
	const { workItem, project, contact } = value as Record<string, unknown>;
	if (
		typeof workItem !== "string" ||
		!WORK_ITEM.test(workItem) ||
		(project !== undefined &&
			(typeof project !== "string" || !PROJECT.test(project))) ||
		typeof contact !== "string" ||
		// biome-ignore lint/suspicious/noControlCharactersInRegex: refusing control characters is the point
		/[\u0000-\u001f\u007f-\u009f‪-‮⁦-⁩]/.test(contact) ||
		!contact.trim() ||
		contact.trim().length > CONTACT_LIMIT
	)
		throw invalid();
	return {
		workItem,
		...(project ? { project } : {}),
		contact: contact.trim(),
	};
}

function commentId(now: number): string {
	const random = Array.from(crypto.getRandomValues(new Uint8Array(8)), (byte) =>
		byte.toString(16).padStart(2, "0"),
	).join("");
	return `${now}-${random}`;
}

function recipientView(comment: Comment) {
	return {
		id: comment.id,
		anchor: comment.anchor,
		text: comment.text ?? null,
		voice: comment.voice !== undefined,
		createdAt: comment.createdAt,
		recorded: comment.recordedAt !== undefined,
		state: comment.addressedAt === undefined ? "received" : "addressed",
		reply: comment.reply ?? null,
		...(comment.version === undefined ? {} : { version: comment.version }),
	};
}

function ownerView(comment: Comment) {
	return {
		shareId: comment.shareId,
		id: comment.id,
		anchor: comment.anchor,
		text: comment.text ?? null,
		voice: comment.voice ?? null,
		createdAt: comment.createdAt,
		workItem: comment.workItem,
		project: comment.project ?? null,
		contact: comment.contact,
		recordedAt: comment.recordedAt ?? null,
		space: comment.space ?? null,
		version: comment.version ?? null,
		reader: comment.by ?? null,
		reply: comment.reply ?? null,
		addressedAt: comment.addressedAt ?? null,
	};
}

async function readForm(request: Request): Promise<FormData> {
	const type = request.headers.get("Content-Type") ?? "";
	if (!/^multipart\/form-data;/i.test(type))
		throw new HttpError(415, "Send a comment as multipart form data.");
	if (Number(request.headers.get("Content-Length") ?? 0) > BODY_LIMIT)
		throw new HttpError(413, "The comment is too large.");
	const body = await boundedBody(request, BODY_LIMIT);
	try {
		return await new Response(body, {
			headers: { "Content-Type": type },
		}).formData();
	} catch {
		throw new HttpError(400, "The comment could not be read.");
	}
}

async function voicePart(
	form: FormData,
): Promise<{ bytes: Uint8Array; meta: Voice } | undefined> {
	const value = form.get("voice");
	if (value === null) return;
	if (typeof value === "string")
		throw new HttpError(400, "The voice memo must be a file.");
	const contentType = value.type.split(";")[0]?.trim().toLowerCase() ?? "";
	const check = VOICE_TYPES[contentType];
	if (!check) throw new HttpError(415, "Unsupported voice memo format.");
	if (!value.size) throw new HttpError(400, "The voice memo is empty.");
	if (value.size > COMMENT_LIMITS.voice)
		throw new HttpError(
			413,
			"The voice memo is too large. Keep it to 2 minutes.",
		);
	const bytes = new Uint8Array(await value.arrayBuffer());
	if (!check(bytes))
		throw new HttpError(415, "The voice memo does not match its format.");
	return {
		bytes,
		meta: { contentType, size: bytes.byteLength, sha256: await digest(bytes) },
	};
}

// reader is the key that wrote it (SPACE_KEY for the space's own key, so the
// value is never empty); absent on comments written before it was recorded.
const SPACE_KEY = "space";
const readerOf = (by?: string) => by || SPACE_KEY;

type Listed = {
	key: string;
	waiting: boolean;
	uploaded: Date;
	reader?: string;
};

// Every comment object of a space, up to one past its ceiling, with whether
// each still waits for a reply (from metadata, without reading the body).
async function listSpace(env: CommentEnv, share: CommentShare) {
	const listed: Listed[] = [];
	let cursor: string | undefined;
	do {
		const page = await env.MEDIA.list({
			prefix: `comments/${share.id}/`,
			cursor,
			include: ["customMetadata"],
		});
		for (const object of page.objects)
			listed.push({
				key: object.key,
				waiting: object.customMetadata?.state !== "addressed",
				uploaded: object.uploaded,
				reader: object.customMetadata?.reader,
			});
		cursor = page.truncated ? page.cursor : undefined;
	} while (cursor && listed.length <= COMMENT_LIMITS.spaceCeiling);
	return listed;
}

async function full(env: CommentEnv, share: CommentShare): Promise<boolean> {
	if (!share.space) {
		const page = await env.MEDIA.list({
			prefix: `comments/${share.id}/`,
			limit: COMMENT_LIMITS.perShare + 1,
		});
		return page.objects.length >= COMMENT_LIMITS.perShare;
	}
	const listed = await listSpace(env, share);
	return (
		listed.length >= COMMENT_LIMITS.spaceCeiling ||
		listed.filter((each) => each.waiting).length >=
			COMMENT_LIMITS.waitingPerSpace
	);
}

async function submit(
	request: Request,
	env: CommentEnv,
	share: CommentShare,
	binding: CommentBinding,
	author: CommentAuthor,
): Promise<Response> {
	const form = await readForm(request);
	const anchor = form.get("anchor");
	if (typeof anchor !== "string")
		throw new HttpError(400, "Say which part of the page this is about.");
	if (share.film) {
		const film = FILM_ANCHOR.exec(anchor);
		if (
			!film ||
			(film[1] !== undefined && Number(film[1]) > (share.space?.version ?? 0))
		)
			throw new HttpError(
				400,
				"Say where in the film this is: general, or v:N t:S.SS with optional x:0.000 y:0.000.",
			);
	} else if (!ANCHOR.test(anchor))
		throw new HttpError(400, "Say which part of the page this is about.");
	const text = cleanText(
		form.get("text") ?? undefined,
		COMMENT_LIMITS.text,
		"comment",
	);
	const voice = await voicePart(form);
	if (text === undefined && !voice)
		throw new HttpError(400, "Write a comment or record a voice memo.");
	if (await full(env, share))
		throw new HttpError(
			429,
			"This page has taken all the comments it can. Reply to the message that sent it.",
		);
	const now = Date.now();
	const comment: Comment = {
		shareId: share.id,
		id: commentId(now),
		anchor,
		...(text === undefined ? {} : { text }),
		...(voice ? { voice: voice.meta } : {}),
		createdAt: now,
		workItem: binding.workItem,
		...(binding.project ? { project: binding.project } : {}),
		contact: author.contact ?? binding.contact,
		...(share.space
			? { space: share.space.slug, version: share.space.version }
			: {}),
		...(author.by ? { by: author.by } : {}),
	};
	if (voice)
		await env.MEDIA.put(voiceKey(share.id, comment.id), voice.bytes, {
			httpMetadata: { contentType: voice.meta.contentType },
			sha256: voice.meta.sha256,
		});
	await env.MEDIA.put(
		objectKey(share.id, comment.id),
		JSON.stringify(comment),
		{
			customMetadata: { state: "pending", reader: readerOf(comment.by) },
			onlyIf: { etagDoesNotMatch: "*" },
		},
	);
	return response(recipientView(comment), 201);
}

// In a space a reader sees only what their own key sent, and on the current
// version only what was written on it or still waited for a reply when it was
// published; earlier answered comments stay with the versions they were on.
function visible(
	comment: Comment,
	share: CommentShare,
	author: CommentAuthor,
): boolean {
	if (!share.space) return true;
	if ((comment.by ?? "") !== (author.by ?? "")) return false;
	return (
		comment.version === share.space.version ||
		comment.addressedAt === undefined ||
		comment.addressedAt > share.space.publishedAt
	);
}

// The keys worth reading for one reader. Only their own comments are read (by
// the reader recorded in metadata; one written before that is always read and
// left to visible(), as the old 500 cap bounded those). In a space an answered comment last written well before the
// current version was published cannot be visible (its reply is its last
// write), so all their waiting comments are read, and of the answered ones
// only the newest written since, bounded; visible() decides exactly.
const SKEW_MS = 5 * 60 * 1000;
async function candidates(
	env: CommentEnv,
	share: CommentShare,
	author: CommentAuthor,
): Promise<string[]> {
	if (!share.space) {
		const page = await env.MEDIA.list({
			prefix: `comments/${share.id}/`,
			limit: COMMENT_LIMITS.perShare,
		});
		return page.objects.map((object) => object.key);
	}
	const since = share.space.publishedAt - SKEW_MS;
	const by = readerOf(author.by);
	const listed = await listSpace(env, share);
	const answered = listed
		.filter(
			(each) =>
				each.reader === by && !each.waiting && each.uploaded.getTime() >= since,
		)
		.slice(-COMMENT_LIMITS.waitingPerSpace);
	const keep = new Set(answered.map((each) => each.key));
	return listed
		.filter(
			(each) =>
				each.reader === undefined ||
				keep.has(each.key) ||
				(each.reader === by && each.waiting),
		)
		.map((each) => each.key);
}

async function ownComments(
	env: CommentEnv,
	share: CommentShare,
	author: CommentAuthor,
) {
	const comments = await Promise.all(
		(await candidates(env, share, author)).map(async (key) => {
			const stored = await env.MEDIA.get(key);
			return stored ? await stored.json<Comment>() : undefined;
		}),
	);
	return response({
		comments: comments.flatMap((comment) =>
			comment && visible(comment, share, author)
				? [recipientView(comment)]
				: [],
		),
	});
}

async function authorize(
	share: CommentShare,
	token: string,
): Promise<CommentAuthor | undefined> {
	if (share.authorize) return share.authorize(token);
	if (share.answerHash && (await equal(await hash(token), share.answerHash)))
		return {};
}

// The viewer reads a film's notes itself, and a browser sends no Origin on a
// same-origin GET; Sec-Fetch-Site, which a page cannot set, says it is ours.
function commentOrigin(request: Request): string | undefined {
	const origin = allowedOrigin(request);
	if (origin) return origin;
	if (
		request.method === "GET" &&
		!request.headers.has("Origin") &&
		request.headers.get("Sec-Fetch-Site") === "same-origin"
	)
		return new URL(request.url).origin;
}

export async function recipientComments(
	request: Request,
	env: CommentEnv,
	shareId: string,
	load: () => Promise<CommentShare>,
): Promise<Response> {
	const origin = commentOrigin(request);
	if (!origin)
		throw new HttpError(
			403,
			"Comments are accepted only from the page itself.",
		);
	try {
		if (request.method === "OPTIONS")
			return withCors(
				new Response(null, {
					status: 204,
					headers: {
						"Access-Control-Allow-Methods": "GET, POST",
						"Access-Control-Allow-Headers": "Authorization",
						"Access-Control-Max-Age": "600",
					},
				}),
				origin,
			);
		if (request.method !== "GET" && request.method !== "POST")
			throw new HttpError(405, "Method not allowed.");
		const ip = request.headers.get("CF-Connecting-IP") ?? "unknown";
		const limit = await env.COMMENT_LIMIT?.limit({
			key: `${shareId} ${ip} ${request.method}`,
		});
		if (limit?.success === false)
			throw new HttpError(429, "Too many comments at once. Wait a minute.");
		const share = await load();
		if (!share.ready || !share.comments)
			throw new HttpError(404, "Share unavailable.");
		const author = await authorize(share, bearer(request));
		if (!author) throw new HttpError(401, "Open the full link to comment.");
		const result =
			request.method === "POST"
				? await submit(request, env, share, share.comments, author)
				: await ownComments(env, share, author);
		return withCors(result, origin);
	} catch (error) {
		if (error instanceof HttpError)
			return withCors(response({ error: error.message }, error.status), origin);
		throw error;
	}
}

async function stored(
	env: CommentEnv,
	shareId: string,
	id: string,
): Promise<{ comment: Comment; etag: string }> {
	const object = await env.MEDIA.get(objectKey(shareId, id));
	if (!object) throw new HttpError(404, "No such comment.");
	return { comment: await object.json<Comment>(), etag: object.etag };
}

async function list(env: CommentEnv, url: URL): Promise<Response> {
	const share = url.searchParams.get("share");
	const state = url.searchParams.get("state") ?? "pending";
	const after = url.searchParams.get("after");
	if (
		(share !== null && !SHARE_ID.test(share)) ||
		(after !== null && !COMMENT_KEY.test(after)) ||
		!["pending", "recorded", "addressed", "all"].includes(state)
	)
		throw new HttpError(
			400,
			"Use share=ID, state=pending, recorded, addressed or all, and after=the next value from a previous page.",
		);
	const prefix = share ? `comments/${share}/` : "comments/";
	const keys: string[] = [];
	let cursor: string | undefined;
	let more = false;
	do {
		const page = await env.MEDIA.list({
			prefix,
			cursor,
			...(after && !cursor ? { startAfter: after } : {}),
			include: ["customMetadata"],
		});
		for (const object of page.objects) {
			if (state !== "all" && object.customMetadata?.state !== state) continue;
			if (keys.length === COMMENT_LIMITS.list) {
				more = true;
				break;
			}
			keys.push(object.key);
		}
		cursor = page.truncated ? page.cursor : undefined;
		if (more) break;
	} while (cursor);
	const comments = await Promise.all(
		keys.map(async (key) => {
			const object = await env.MEDIA.get(key);
			return object ? await object.json<Comment>() : undefined;
		}),
	);
	return response({
		comments: comments.flatMap((comment) =>
			comment ? [ownerView(comment)] : [],
		),
		more,
		next: more ? (keys.at(-1) ?? null) : null,
	});
}

async function voice(
	env: CommentEnv,
	shareId: string,
	id: string,
): Promise<Response> {
	const { comment } = await stored(env, shareId, id);
	if (!comment.voice)
		throw new HttpError(404, "This comment has no voice memo.");
	const object = await env.MEDIA.get(voiceKey(shareId, id));
	if (!object) throw new HttpError(404, "This comment has no voice memo.");
	return new Response(object.body, {
		headers: {
			"Content-Type": comment.voice.contentType,
			"Content-Length": `${object.size}`,
			"X-Content-SHA256": comment.voice.sha256,
		},
	});
}

async function markRecorded(
	env: CommentEnv,
	shareId: string,
	id: string,
): Promise<Response> {
	const { comment, etag } = await stored(env, shareId, id);
	if (comment.recordedAt !== undefined) return response(ownerView(comment));
	const recorded = { ...comment, recordedAt: Date.now() };
	const written = await env.MEDIA.put(
		objectKey(shareId, id),
		JSON.stringify(recorded),
		{
			customMetadata: { state: "recorded", reader: readerOf(comment.by) },
			onlyIf: { etagMatches: etag },
		},
	);
	if (!written)
		throw new HttpError(409, "The comment changed meanwhile. Try again.");
	return response(ownerView(recorded));
}

async function replyTo(
	request: Request,
	env: CommentEnv,
	shareId: string,
	id: string,
): Promise<Response> {
	let value: unknown;
	try {
		const body: unknown = JSON.parse(
			new TextDecoder("utf-8", { fatal: true, ignoreBOM: false }).decode(
				await boundedBody(request, COMMENT_LIMITS.reply * 4 + 1024),
			),
		);
		if (typeof body !== "object" || body === null || Array.isArray(body))
			throw new Error();
		value = (body as Record<string, unknown>).text;
	} catch (error) {
		if (error instanceof HttpError) throw error;
		throw new HttpError(400, "Invalid JSON request.");
	}
	const text = cleanText(value, COMMENT_LIMITS.reply, "reply");
	if (text === undefined) throw new HttpError(400, "Write the reply text.");
	const { comment, etag } = await stored(env, shareId, id);
	if (!comment.space)
		throw new HttpError(409, "Only a comment in a space takes a reply.");
	if (comment.recordedAt === undefined)
		throw new HttpError(409, "Relay the comment to zm before replying.");
	if (comment.reply === text) return response(ownerView(comment));
	const addressed = { ...comment, reply: text, addressedAt: Date.now() };
	const written = await env.MEDIA.put(
		objectKey(shareId, id),
		JSON.stringify(addressed),
		{
			customMetadata: { state: "addressed", reader: readerOf(comment.by) },
			onlyIf: { etagMatches: etag },
		},
	);
	if (!written)
		throw new HttpError(409, "The comment changed meanwhile. Try again.");
	return response(ownerView(addressed));
}

export async function ownerComments(
	request: Request,
	env: CommentEnv,
	url: URL,
): Promise<Response> {
	if (url.pathname === "/api/v1/comments") {
		if (request.method !== "GET")
			throw new HttpError(405, "Method not allowed.");
		return list(env, url);
	}
	const match =
		/^\/api\/v1\/comments\/([a-f0-9-]{36})\/([0-9a-f-]{1,40})(?:\/(voice|recorded|reply))?$/.exec(
			url.pathname,
		);
	if (!match || !COMMENT_ID.test(match[2]))
		throw new HttpError(404, "Not found.");
	const [, shareId, id, action] = match;
	if (action === "recorded") {
		if (request.method !== "POST")
			throw new HttpError(405, "Method not allowed.");
		return markRecorded(env, shareId, id);
	}
	if (action === "reply") {
		if (request.method !== "POST")
			throw new HttpError(405, "Method not allowed.");
		return replyTo(request, env, shareId, id);
	}
	if (request.method !== "GET") throw new HttpError(405, "Method not allowed.");
	if (action === "voice") return voice(env, shareId, id);
	return response(ownerView((await stored(env, shareId, id)).comment));
}
