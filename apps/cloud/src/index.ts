import {
	type Brand,
	BRANDS,
	brandOf,
	DEFAULT_BRAND,
	fillBrand,
	knownBrand,
} from "./brands";
import {
	answerToken,
	ownerAnswers,
	parseQuestions,
	type Question,
	recipientAnswers,
} from "./answers";
import { CARD_HEIGHT, CARD_WIDTH, renderCard } from "./card";
import {
	type CommentBinding,
	ownerComments,
	parseCommentBinding,
	recipientComments,
} from "./comments";
import { ID as FEEDBACK_ID, feedback } from "./feedback";
import { recovery } from "./recovery";
import {
	bearer,
	boundedBody,
	equal,
	HttpError,
	hash,
	response,
	trimStray,
} from "./shared";
import {
	attachVersion,
	type Caller,
	checkPublishable,
	publicSpace,
	publishLimited,
	type Space,
	spaceLink,
	spaces,
	storedSpace,
	validSlug,
} from "./spaces";

type RuntimeEnv = Env & {
	UPLOAD_TOKEN?: string;
	PUBLISH_TOKEN?: string;
	PUBLISH_COMMENTS_WORK_ITEM?: string;
	PUBLISH_COMMENTS_PROJECT?: string;
	PUBLISH_BRAND?: string;
	FEEDBACK_SITES?: string;
	SHARE_ORIGIN?: string;
};

interface Share {
	id: string;
	owner: string;
	readHash: string;
	title: string;
	description?: string;
	contentType: string;
	size: number;
	uploadId: string;
	expiresAt: number;
	ready: boolean;
	pageCsp?: string;
	questions?: Question[];
	comments?: CommentBinding;
	answerHash?: string;
	spaceSlug?: string;
	publishKey?: true;
	brand?: string;
}

const SELF_HOSTED_OWNER = "self-hosted-owner";
const PART_SIZE = 8 * 1024 * 1024;
const CAPTIONS_LIMIT = 256 * 1024;
const CARD_LIMIT = 2 * 1024 * 1024;
const PAGE_CARD_LIMIT = 1024 * 1024;
const DESCRIPTION_LIMIT = 200;
const PAGE_DESCRIPTION = "Open the link to view this page.";
const PAGE_LIMIT = PART_SIZE;
const PAGE_SCRIPT_LIMIT = 32;
const CSP =
	"default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self'; media-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";
// The rrweb replay rebuilds the recorded page in a sandboxed iframe with the
// page's inlined CSS and style attributes, which need inline styles; scripts
// stay self-only and recorded images from other origins are not fetched.
const REWIND_CSP =
	"default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' blob:; font-src 'self' data:; media-src 'self' blob:; connect-src 'self'; frame-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";

const rewindPage = (pathname: string) =>
	pathname.startsWith("/rewind/") &&
	FEEDBACK_ID.test(pathname.slice("/rewind/".length));
const PAGE_RESPONSE_PATH =
	/^\/api\/v1\/(?:shares\/[a-f0-9-]{36}\/(?:page|media)|spaces\/[a-z0-9-]{1,40}\/(?:page|versions\/\d{1,6}))$/;
const PAGE_PATH =
	/^\/api\/v1\/(shares\/[a-f0-9-]{36}|spaces\/[a-z0-9-]{1,40})\/page$/;
const VIEWER_PATH = /^\/s\/([a-f0-9-]{36})$/;
const SPACE_PATH = /^\/([a-z0-9-]{3,40})$/;
const SPACE_DESCRIPTION = "Open the full link to view this review.";
const CARD_PATH = /^\/s\/([a-f0-9-]{36})\/card$/;
const SPACE_CARD_PATH = /^\/([a-z0-9-]{3,40})\/card$/;
const PAGE_TYPE = "text/html";
const VIDEO_TYPE = "video/mp4";
const TYPES = new Set([VIDEO_TYPE, "image/png", "image/jpeg", PAGE_TYPE]);
const MEDIA_PAGE_CSP = "sandbox; default-src 'none'";
// Pages share this origin, so each one runs in an opaque origin: it cannot
// reach this server's cookies or storage, nor other shares the browser holds.
const PAGE_SANDBOX = "sandbox allow-scripts allow-forms";

function pageCsp(scriptHashes: string[]): string {
	const scripts = scriptHashes.length
		? scriptHashes.map((value) => `'sha256-${value}'`).join(" ")
		: "'none'";
	return [
		"default-src 'none'",
		`script-src ${scripts}`,
		"style-src 'unsafe-inline'",
		"img-src data: blob:",
		"font-src data:",
		"media-src data: blob:",
		"connect-src 'self'",
		"form-action 'self'",
		"frame-ancestors 'self'",
		"base-uri 'none'",
	].join("; ");
}

async function inlineScriptHashes(html: string): Promise<string[]> {
	const scripts: string[] = [];
	let current: string | undefined;
	await new HTMLRewriter()
		.on("script", {
			element(element) {
				current = element.hasAttribute("src") ? undefined : "";
				element.onEndTag(() => {
					if (current !== undefined) scripts.push(current);
					current = undefined;
				});
			},
			text(chunk) {
				if (current !== undefined) current += chunk.text;
			},
		})
		.transform(new Response(html))
		.arrayBuffer();
	const unique = new Set<string>();
	for (const script of scripts) {
		if (unique.size >= PAGE_SCRIPT_LIMIT) break;
		// Browsers hash the script after the parser turns CRLF and CR into LF.
		const text = script.replace(/\r\n?/g, "\n");
		const digest = new Uint8Array(
			await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text)),
		);
		unique.add(btoa(String.fromCharCode(...digest)));
	}
	return [...unique];
}

async function owner(request: Request, env: RuntimeEnv): Promise<string> {
	if (!env.UPLOAD_TOKEN || env.UPLOAD_TOKEN.length < 32) {
		throw new HttpError(
			503,
			"Sharing has not been configured by the server owner.",
		);
	}
	const token = bearer(request);
	if (!(await equal(token, env.UPLOAD_TOKEN)))
		throw new HttpError(401, "Invalid upload credential.");
	return SELF_HOSTED_OWNER;
}

// The publish key is accepted only where a route asks for a Caller; everywhere
// else it fails inside owner() exactly as a key the server never issued.
async function caller(request: Request, env: RuntimeEnv): Promise<Caller> {
	const token = bearer(request);
	const publish =
		!!env.UPLOAD_TOKEN &&
		env.UPLOAD_TOKEN.length >= 32 &&
		!!env.PUBLISH_TOKEN &&
		env.PUBLISH_TOKEN.length >= 32 &&
		!(await equal(token, env.UPLOAD_TOKEN)) &&
		(await equal(token, env.PUBLISH_TOKEN));
	if (publish) return { id: SELF_HOSTED_OWNER, publish: true };
	return { id: await owner(request, env), publish: false };
}

async function deny(request: Request, env: RuntimeEnv): Promise<never> {
	await owner(request, env);
	throw new HttpError(401, "Invalid upload credential.");
}

async function json(request: Request): Promise<Record<string, unknown>> {
	try {
		const value: unknown = JSON.parse(
			new TextDecoder().decode(await boundedBody(request, 256 * 1024)),
		);
		if (typeof value !== "object" || value === null || Array.isArray(value))
			throw new Error();
		return value as Record<string, unknown>;
	} catch (error) {
		if (error instanceof HttpError) throw error;
		throw new HttpError(400, "Invalid JSON request.");
	}
}

async function load(env: RuntimeEnv, id: string): Promise<Share> {
	if (await env.MEDIA.head(`revoked/${id}`))
		throw new HttpError(404, "Share unavailable.");
	const object = await env.MEDIA.get(`shares/${id}.json`);
	if (!object) throw new HttpError(404, "Share unavailable.");
	const share = await object.json<Share>();
	if (share.expiresAt <= Date.now())
		throw new HttpError(404, "Share unavailable.");
	return share;
}

async function readable(
	request: Request,
	share: Share,
	queryToken = "",
): Promise<string> {
	const cookie = request.headers
		.get("Cookie")
		?.split(";")
		.map((value) => value.trim())
		.find((value) => value.startsWith("capux_read="))
		?.slice(11);
	const token = bearer(request) || cookie || queryToken;
	if (!share.ready || !(await equal(await hash(token), share.readHash)))
		throw new HttpError(404, "Share unavailable.");
	return token;
}

function shareOrigin(request: Request, env: RuntimeEnv): string {
	const configured = env.SHARE_ORIGIN?.trim();
	return configured ? new URL(configured).origin : new URL(request.url).origin;
}

function parseDescription(
	value: unknown,
	contentType: string,
): string | undefined {
	if (value === undefined) return;
	if (contentType !== PAGE_TYPE)
		throw new HttpError(
			400,
			"Only an HTML page share can carry a description.",
		);
	if (
		typeof value !== "string" ||
		// biome-ignore lint/suspicious/noControlCharactersInRegex: refusing control characters is the point
		/[\u0000-\u001f\u007f-\u009f\u202a-\u202e\u2066-\u2069]/.test(value) ||
		value.trim().length > DESCRIPTION_LIMIT
	)
		throw new HttpError(
			400,
			`A description is one plain line of at most ${DESCRIPTION_LIMIT} characters.`,
		);
	return value.trim() || undefined;
}

async function create(request: Request, env: RuntimeEnv): Promise<Response> {
	const who = await caller(request, env);
	const ownerId = who.id;
	const body = await json(request);
	const published = who.publish
		? await checkPublishable(env, body.space, ownerId).catch(() => undefined)
		: undefined;
	if (who.publish) {
		if (!published?.publishKey) return deny(request, env);
		if (body.questions !== undefined || body.comments !== undefined)
			throw new HttpError(
				400,
				"The publish key cannot bind questions or comments; the space keeps its own.",
			);
		await publishLimited(env);
	}
	const { title, size, contentType } = body;
	const days = body.expiresInDays ?? 7;
	if (
		typeof title !== "string" ||
		title.length > 240 ||
		typeof size !== "number" ||
		!Number.isSafeInteger(size) ||
		size < 1 ||
		size > 20 * 1024 ** 3 ||
		typeof contentType !== "string" ||
		!TYPES.has(contentType) ||
		(contentType === PAGE_TYPE && size > PAGE_LIMIT) ||
		typeof days !== "number" ||
		!Number.isInteger(days) ||
		days < 1 ||
		days > 30
	) {
		throw new HttpError(
			400,
			"Choose a video, image or HTML page (at most 8 MiB), a valid size, and an expiry from 1 to 30 days.",
		);
	}
	if (body.questions !== undefined && contentType !== PAGE_TYPE)
		throw new HttpError(400, "Only an HTML page share can carry questions.");
	const questions =
		body.questions === undefined ? undefined : parseQuestions(body.questions);
	if (
		body.comments !== undefined &&
		contentType !== PAGE_TYPE &&
		!(contentType === VIDEO_TYPE && body.space !== undefined)
	)
		throw new HttpError(
			400,
			"Only an HTML page share or a video in a space can take comments.",
		);
	const comments =
		body.comments === undefined
			? undefined
			: parseCommentBinding(body.comments);
	const description = parseDescription(body.description, contentType);
	const origin = shareOrigin(request, env);
	const brand =
		body.space === undefined && !who.publish && knownBrand(body.brand)
			? body.brand
			: undefined;
	const space =
		published ??
		(body.space === undefined
			? undefined
			: await checkPublishable(env, body.space, ownerId));
	if (space && who.publish && contentType !== PAGE_TYPE)
		throw new HttpError(
			400,
			"With this key a space publishes HTML pages only.",
		);
	if (space && contentType !== PAGE_TYPE && contentType !== VIDEO_TYPE)
		throw new HttpError(400, "A space publishes HTML pages or MP4 videos.");
	const latest = space?.versions.at(-1);
	const before = latest
		? await load(env, latest.shareId).catch(() => undefined)
		: undefined;
	if (before && before.contentType !== contentType)
		throw new HttpError(
			409,
			before.contentType === VIDEO_TYPE
				? "This space holds videos; publish an MP4 video to it."
				: "This space holds HTML pages; publish an HTML page to it.",
		);
	const id = crypto.randomUUID();
	const token = Array.from(crypto.getRandomValues(new Uint8Array(32)), (byte) =>
		byte.toString(16).padStart(2, "0"),
	).join("");
	const upload = await env.MEDIA.createMultipartUpload(`media/${id}`, {
		httpMetadata: { contentType },
	});
	// A space's version is read only through the space, so its own read key is
	// thrown away and /s/ID never opens it.
	const share: Share = {
		id,
		owner: ownerId,
		readHash: await hash(space ? crypto.randomUUID() + token : token),
		title: title.trim() || `${DEFAULT_BRAND.name} recording`,
		...(description ? { description } : {}),
		contentType,
		size,
		uploadId: upload.uploadId,
		expiresAt: Date.now() + (space?.days ?? days) * 86400000,
		ready: false,
		...(questions ? { questions } : {}),
		...(comments ? { comments } : {}),
		...((questions || comments) && !space
			? { answerHash: await hash(await answerToken(token)) }
			: {}),
		...(space ? { spaceSlug: space.slug } : {}),
		...(who.publish ? { publishKey: true as const } : {}),
		...(brand ? { brand } : {}),
	};
	const sharePath = space ? `/${space.slug}` : `/s/${id}#${token}`;
	const shareUrl = space
		? spaceLink(origin, space.slug)
		: `${origin}${sharePath}`;
	await env.MEDIA.put(`shares/${id}.json`, JSON.stringify(share));
	return response(
		{
			id,
			partSize: PART_SIZE,
			sharePath,
			shareUrl,
			expiresAt: share.expiresAt,
		},
		201,
	);
}

function byteRange(
	header: string | null,
	size: number,
): { offset: number; length: number } | undefined {
	if (!header) return;
	const match = /^bytes=(\d*)-(\d*)$/.exec(header);
	if (!match || (!match[1] && !match[2]))
		throw new HttpError(416, "Invalid byte range.");
	let start: number;
	let end: number;
	if (!match[1]) {
		const suffix = Number(match[2]);
		if (!Number.isSafeInteger(suffix) || suffix < 1)
			throw new HttpError(416, "Invalid byte range.");
		start = Math.max(0, size - suffix);
		end = size - 1;
	} else {
		start = Number(match[1]);
		end = match[2] ? Math.min(Number(match[2]), size - 1) : size - 1;
	}
	if (
		!Number.isSafeInteger(start) ||
		!Number.isSafeInteger(end) ||
		start < 0 ||
		start >= size ||
		end < start
	)
		throw new HttpError(416, "Invalid byte range.");
	return { offset: start, length: end - start + 1 };
}

async function media(
	request: Request,
	env: RuntimeEnv,
	share: Share,
): Promise<Response> {
	await readable(
		request,
		share,
		share.contentType === PAGE_TYPE
			? ""
			: (new URL(request.url).searchParams.get("token") ?? ""),
	);
	const response = await mediaResponse(request, env, share);
	response.headers.set("Access-Control-Allow-Origin", "*");
	response.headers.set(
		"Access-Control-Expose-Headers",
		"Accept-Ranges, Content-Length, Content-Range, Content-Type",
	);
	return response;
}

// The caller has already checked the reader's credential.
async function mediaResponse(
	request: Request,
	env: RuntimeEnv,
	share: Pick<Share, "id" | "contentType" | "size">,
): Promise<Response> {
	const range =
		request.method === "HEAD"
			? undefined
			: byteRange(request.headers.get("Range"), share.size);
	const object =
		request.method === "HEAD"
			? await env.MEDIA.head(`media/${share.id}`)
			: await env.MEDIA.get(`media/${share.id}`, { range });
	if (!object) throw new HttpError(404, "Share unavailable.");
	const headers = new Headers({
		"Content-Type": share.contentType,
		"Content-Length": `${range?.length ?? object.size}`,
		"Accept-Ranges": "bytes",
		ETag: object.httpEtag,
	});
	if (share.contentType === PAGE_TYPE) {
		headers.set("Content-Disposition", "attachment");
		headers.set("Content-Security-Policy", MEDIA_PAGE_CSP);
	}
	if (range)
		headers.set(
			"Content-Range",
			`bytes ${range.offset}-${range.offset + range.length - 1}/${object.size}`,
		);
	return new Response(
		"body" in object && object.body instanceof ReadableStream
			? object.body
			: null,
		{ status: range ? 206 : 200, headers },
	);
}

async function servePage(
	request: Request,
	env: RuntimeEnv,
	share: Share,
): Promise<Response> {
	await readable(request, share);
	return pageResponse(env, share, request.method);
}

async function pageResponse(
	env: RuntimeEnv,
	share: Pick<Share, "id" | "contentType" | "pageCsp">,
	method: string,
): Promise<Response> {
	if (share.contentType !== PAGE_TYPE || !share.pageCsp)
		throw new HttpError(404, "Share unavailable.");
	const object =
		method === "HEAD"
			? await env.MEDIA.head(`media/${share.id}`)
			: await env.MEDIA.get(`media/${share.id}`);
	if (!object) throw new HttpError(404, "Share unavailable.");
	return new Response(
		"body" in object && object.body instanceof ReadableStream
			? object.body
			: null,
		{
			headers: {
				"Content-Type": "text/html; charset=utf-8",
				"Content-Length": `${object.size}`,
				// Pages published before the viewer framed them stored 'none'.
				"Content-Security-Policy": `${share.pageCsp.replace(
					"frame-ancestors 'none'",
					"frame-ancestors 'self'",
				)}; ${PAGE_SANDBOX}`,
				"X-Frame-Options": "SAMEORIGIN",
			},
		},
	);
}

async function downloadPage(
	env: RuntimeEnv,
	share: Pick<Share, "id" | "contentType">,
): Promise<Response> {
	const object = await env.MEDIA.get(`media/${share.id}`);
	if (!object || share.contentType !== PAGE_TYPE)
		throw new HttpError(404, "No such version.");
	return new Response(object.body, {
		headers: {
			"Content-Type": PAGE_TYPE,
			"Content-Length": `${object.size}`,
			"Content-Disposition": "attachment",
			"Content-Security-Policy": MEDIA_PAGE_CSP,
		},
	});
}

async function publishPage(env: RuntimeEnv, share: Share): Promise<void> {
	const object = await env.MEDIA.get(`media/${share.id}`);
	if (!object) throw new HttpError(404, "Share unavailable.");
	let html: string;
	try {
		html = new TextDecoder("utf-8", { fatal: true, ignoreBOM: false }).decode(
			await object.arrayBuffer(),
		);
	} catch {
		await env.MEDIA.put(`revoked/${share.id}`, "revoked");
		await env.MEDIA.delete(`media/${share.id}`);
		throw new HttpError(415, "An HTML page must be UTF-8.");
	}
	share.pageCsp = pageCsp(await inlineScriptHashes(html));
}

async function putCaptions(
	request: Request,
	env: RuntimeEnv,
	share: Share,
): Promise<Response> {
	if (!share.ready || share.contentType !== "video/mp4")
		throw new HttpError(409, "Captions need a published video.");
	const bytes = await boundedBody(request, CAPTIONS_LIMIT);
	let text: string;
	try {
		text = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(
			bytes,
		);
	} catch {
		throw new HttpError(400, "Captions must be UTF-8 WebVTT.");
	}
	if (!/^\uFEFF?WEBVTT(?:[ \t\r\n]|$)/.test(text))
		throw new HttpError(400, "Captions must be UTF-8 WebVTT.");
	await env.MEDIA.put(`captions/${share.id}`, bytes, {
		httpMetadata: { contentType: "text/vtt; charset=utf-8" },
	});
	// A revoke that landed while the body streamed has already deleted captions/ID.
	if (await env.MEDIA.head(`revoked/${share.id}`)) {
		await env.MEDIA.delete(`captions/${share.id}`);
		throw new HttpError(404, "Share unavailable.");
	}
	return new Response(null, { status: 204 });
}

async function captions(
	request: Request,
	env: RuntimeEnv,
	share: Share,
): Promise<Response> {
	await readable(request, share);
	const object = await env.MEDIA.get(`captions/${share.id}`);
	if (!object) throw new HttpError(404, "Share unavailable.");
	return new Response(object.body, {
		headers: { "Content-Type": "text/vtt; charset=utf-8" },
	});
}

function cardType(bytes: Uint8Array): string | undefined {
	const starts = (magic: number[]) =>
		bytes.length >= magic.length && magic.every((byte, i) => bytes[i] === byte);
	if (starts([0xff, 0xd8, 0xff])) return "image/jpeg";
	if (starts([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]))
		return "image/png";
}

function pngSize(bytes: Uint8Array): { width: number; height: number } {
	const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
	const ihdr =
		bytes.length >= 24 &&
		new TextDecoder().decode(bytes.subarray(12, 16)) === "IHDR";
	const width = ihdr ? view.getUint32(16) : 0;
	const height = ihdr ? view.getUint32(20) : 0;
	return width > 0 && width <= 10000 && height > 0 && height <= 10000
		? { width, height }
		: { width: 0, height: 0 };
}

async function putBrand(
	request: Request,
	env: RuntimeEnv,
	share: Share,
): Promise<Response> {
	const { brand } = await json(request);
	if (brand !== null && !knownBrand(brand))
		throw new HttpError(400, "Choose a known brand id, or null for the default.");
	if (share.spaceSlug)
		throw new HttpError(409, "A space wears the brand it was made with.");
	if (!share.ready)
		throw new HttpError(409, "Brand a share once it is published.");
	const next: Share = { ...share, brand: brand ?? undefined };
	await env.MEDIA.put(`shares/${share.id}.json`, JSON.stringify(next));
	return response({ id: share.id, brand: next.brand ?? null });
}

async function putShareCard(
	request: Request,
	env: RuntimeEnv,
	share: Share,
): Promise<Response> {
	const page = share.contentType === PAGE_TYPE;
	if (!page && !share.ready)
		throw new HttpError(
			409,
			"A preview card needs a published video or image share.",
		);
	return putCard(request, env, share.id, page, `revoked/${share.id}`);
}

async function putCard(
	request: Request,
	env: RuntimeEnv,
	id: string,
	page: boolean,
	tombstone: string,
): Promise<Response> {
	const bytes = await boundedBody(request, page ? PAGE_CARD_LIMIT : CARD_LIMIT);
	const type = cardType(bytes);
	if (!type || (page && type !== "image/png"))
		throw new HttpError(
			400,
			page
				? "A page's preview image must be a PNG of at most 1 MiB."
				: "A preview card must be a JPEG or PNG image.",
		);
	const size = type === "image/png" ? pngSize(bytes) : undefined;
	await env.MEDIA.put(`cards/${id}`, bytes, {
		httpMetadata: { contentType: type },
		...(size?.width && size.height
			? {
					customMetadata: {
						width: `${size.width}`,
						height: `${size.height}`,
					},
				}
			: {}),
	});
	// A revoke that landed while the body streamed has already deleted cards/ID.
	if (await env.MEDIA.head(tombstone)) {
		await env.MEDIA.delete(`cards/${id}`);
		throw new HttpError(404, "Share unavailable.");
	}
	return new Response(null, { status: 204 });
}

// Spaces the publish key made before they stored a brand wear PUBLISH_BRAND.
const spaceBrand = (env: RuntimeEnv, space: Space | undefined): Brand =>
	space
		? brandOf(
				space.brand ??
					(space.publishKey ? env.PUBLISH_BRAND?.trim() : undefined),
			)
		: DEFAULT_BRAND;

async function slugBrand(env: RuntimeEnv, slug: string): Promise<Brand> {
	try {
		return spaceBrand(env, await storedSpace(env, slug));
	} catch {
		return DEFAULT_BRAND;
	}
}

const generatedCardKey = (id: string, brand: Brand) =>
	brand === DEFAULT_BRAND
		? `generated-cards/${id}`
		: `generated-cards/${id}-${brand.id}`;

async function shareBrand(env: RuntimeEnv, id: string): Promise<Brand> {
	try {
		return brandOf((await load(env, id)).brand);
	} catch {
		return DEFAULT_BRAND;
	}
}

interface Preview {
	title: string;
	brand: Brand;
	// Only a page's preview says what it is; a video or image keeps the default.
	description?: string;
	image: string;
	card: string;
	type: string;
	width?: string;
	height?: string;
	generated?: string;
}

async function previewCard(
	env: RuntimeEnv,
	id: string,
): Promise<
	| (Pick<Preview, "card" | "type" | "width" | "height"> & { etag: string })
	| undefined
> {
	const card = await env.MEDIA.head(`cards/${id}`);
	const type = card?.httpMetadata?.contentType;
	if (!card || !type) return;
	return {
		card: `cards/${id}`,
		type,
		width: card.customMetadata?.width,
		height: card.customMetadata?.height,
		etag: card.etag,
	};
}

const drawnCard = (key: string) => ({
	card: key,
	generated: key,
	type: "image/png",
	width: `${CARD_WIDTH}`,
	height: `${CARD_HEIGHT}`,
});

async function livePreview(
	env: RuntimeEnv,
	id: string,
): Promise<Preview | undefined> {
	try {
		const share = await load(env, id);
		if (!share.ready || share.spaceSlug) return;
		const page = share.contentType === PAGE_TYPE;
		const brand = brandOf(share.brand);
		const branded = brand !== DEFAULT_BRAND;
		const card =
			(await previewCard(env, id)) ??
			(page ? drawnCard(generatedCardKey(id, brand)) : undefined);
		if (!card) return;
		return {
			...card,
			title: share.title,
			brand,
			...(page ? { description: share.description ?? PAGE_DESCRIPTION } : {}),
			image: `/s/${id}/card${branded ? `?v=${brand.id}` : ""}`,
		};
	} catch {
		// A storage error must not fail the viewer page for people who hold the key.
		return;
	}
}

async function spacePreview(
	env: RuntimeEnv,
	slug: string,
): Promise<Preview | undefined> {
	try {
		const space = await publicSpace(env, slug);
		if (!space) return;
		const brand = spaceBrand(env, space);
		const description = space.description ?? PAGE_DESCRIPTION;
		// The default brand's cards keep the address they had before brands.
		const words = (
			await hash(
				JSON.stringify([
					space.title,
					description,
					...(brand === DEFAULT_BRAND ? [] : [brand.id]),
				]),
			)
		).slice(0, 16);
		const uploaded = await previewCard(env, space.id);
		const card = uploaded ?? drawnCard(`generated-cards/${space.id}-${words}`);
		// The link never changes, so the image's address does when its content
		// does; chat apps cache an image by its address.
		const version = uploaded ? uploaded.etag.slice(0, 16) : words;
		return {
			...card,
			title: space.title,
			brand,
			description,
			image: `/${slug}/card?v=${version}`,
		};
	} catch {
		return;
	}
}

async function generatedCard(
	env: RuntimeEnv,
	key: string,
	brand: Brand,
	title: string,
	description: string,
): Promise<Uint8Array | undefined> {
	const cached = await env.MEDIA.get(key);
	if (cached) return new Uint8Array(await cached.arrayBuffer());
	const image = await renderCard(env.ASSETS, brand, title, description);
	if (image)
		await env.MEDIA.put(key, image, {
			httpMetadata: { contentType: "image/png" },
		});
	return image;
}

async function cardImage(
	request: Request,
	env: RuntimeEnv,
	preview: Preview | undefined,
): Promise<Response> {
	if (!preview) throw new HttpError(404, "Share unavailable.");
	if (preview.generated) {
		const image = await generatedCard(
			env,
			preview.generated,
			preview.brand,
			preview.title,
			preview.description ?? PAGE_DESCRIPTION,
		);
		if (!image) {
			const fallback = new URL(preview.brand.card, request.url);
			return env.ASSETS.fetch(new Request(fallback, request));
		}
		return new Response(request.method === "HEAD" ? null : image, {
			headers: {
				"Content-Type": "image/png",
				"Content-Length": `${image.byteLength}`,
			},
		});
	}
	const object =
		request.method === "HEAD"
			? await env.MEDIA.head(preview.card)
			: await env.MEDIA.get(preview.card);
	if (!object) throw new HttpError(404, "Share unavailable.");
	return new Response(
		"body" in object && object.body instanceof ReadableStream
			? object.body
			: null,
		{
			headers: {
				"Content-Type": object.httpMetadata?.contentType ?? "image/jpeg",
				"Content-Length": `${object.size}`,
			},
		},
	);
}

function withPreview(
	page: Response,
	origin: string,
	preview: Preview,
): Response {
	// The rewriter only escapes quotes in attribute values, so `&` would be read
	// back as the start of an entity.
	const escaped = (value: string) =>
		value
			.replaceAll("&", "&amp;")
			.replaceAll('"', "&quot;")
			.replaceAll("<", "&lt;")
			.replaceAll(">", "&gt;");
	const content = (value: string) => ({
		element(element: Element) {
			element.setAttribute("content", escaped(value));
		},
	});
	const drop = {
		element(element: Element) {
			element.remove();
		},
	};
	const text = (value: string) => ({
		element(element: Element) {
			element.setInnerContent(value);
		},
	});
	const { title, description } = preview;
	const image = `${origin}${preview.image}`;
	const rewriter = new HTMLRewriter()
		.on("title", text(title))
		.on('meta[property="og:title"]', content(title))
		.on('meta[name="twitter:title"]', content(title))
		.on('meta[property="og:image"]', content(image))
		.on('meta[name="twitter:image"]', content(image))
		.on('meta[property="og:image:type"]', content(preview.type))
		.on(
			'meta[property="og:image:width"]',
			preview.width ? content(preview.width) : drop,
		)
		.on(
			'meta[property="og:image:height"]',
			preview.height ? content(preview.height) : drop,
		);
	if (description !== undefined) {
		rewriter
			.on('meta[name="description"]', content(description))
			.on('meta[property="og:description"]', content(description))
			.on('meta[name="twitter:description"]', content(description))
			.on("#title", text(title))
			.on("#status", text("Opening the page…"));
	}
	return rewriter.transform(page);
}

// A slug with no live space (unknown, revoked or expired) names only itself.
function withSlugPreview(
	page: Response,
	slug: string,
	brand: Brand,
): Response {
	const content = (value: string) => ({
		element(element: Element) {
			element.setAttribute("content", value);
		},
	});
	const text = (value: string) => ({
		element(element: Element) {
			element.setInnerContent(value);
		},
	});
	const title = `${slug} · ${brand.name}`;
	return new HTMLRewriter()
		.on("title", text(title))
		.on('meta[property="og:title"]', content(slug))
		.on('meta[name="twitter:title"]', content(slug))
		.on('meta[name="description"]', content(SPACE_DESCRIPTION))
		.on('meta[property="og:description"]', content(SPACE_DESCRIPTION))
		.on('meta[name="twitter:description"]', content(SPACE_DESCRIPTION))
		.on("#title", text(slug))
		.on("#status", text("Opening the page…"))
		.transform(page);
}

function unavailablePage(status: number, brand: Brand): Response {
	const app = brand.name;
	return new Response(
		`<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>Open the original link · ${app}</title><link rel="icon" href="${brand.icon}" type="${brand.iconType}"><link rel="stylesheet" href="/style.css"></head>
<body><main class="viewer"><a class="brand" href="${brand.home}"><img src="${brand.icon}" alt="" width="40" height="40"><span>${app}</span></a><h1>Open the original link</h1><p>This address cannot open the page by itself. Open the full link you were sent (it ends with a long key after #) to view it again.</p><p>If the full link does not open either, it has expired or the sender revoked it. Ask them for a new one.</p><footer>Shared with ${app}</footer></main></body></html>`,
		{
			status,
			headers: {
				"Content-Type": "text/html; charset=utf-8",
				"Content-Security-Policy": CSP.replace(
					"frame-ancestors 'none'",
					"frame-ancestors 'self'",
				),
			},
		},
	);
}

async function route(request: Request, env: RuntimeEnv): Promise<Response> {
	const url = new URL(request.url);
	if (
		url.pathname === "/api/v1/recovery" ||
		url.pathname.startsWith("/api/v1/recovery/")
	)
		return recovery(request, env.MEDIA, await owner(request, env));
	if (
		url.pathname === "/api/v1/feedback" ||
		url.pathname.startsWith("/api/v1/feedback/")
	)
		return feedback(request, env, () => owner(request, env));
	if (
		url.pathname === "/api/v1/answers" ||
		url.pathname.startsWith("/api/v1/answers/")
	) {
		await owner(request, env);
		return ownerAnswers(request, env, url);
	}
	if (
		url.pathname === "/api/v1/comments" ||
		url.pathname.startsWith("/api/v1/comments/")
	) {
		await owner(request, env);
		return ownerComments(request, env, url);
	}
	if (
		url.pathname === "/api/v1/spaces" ||
		url.pathname.startsWith("/api/v1/spaces/")
	)
		return spaces(request, env, url, {
			caller: () => caller(request, env),
			deny: () => deny(request, env),
			publishBrand: env.PUBLISH_BRAND?.trim() || undefined,
			publishComments: env.PUBLISH_COMMENTS_WORK_ITEM?.trim()
				? {
						workItem: env.PUBLISH_COMMENTS_WORK_ITEM.trim(),
						project: env.PUBLISH_COMMENTS_PROJECT?.trim() || undefined,
					}
				: undefined,
			origin: shareOrigin(request, env),
			loadShare: (id) => load(env, id),
			servePage: (share, method) => pageResponse(env, share, method),
			serveVideo: (share) => mediaResponse(request, env, share),
			downloadPage: (share) => downloadPage(env, share),
			putCard: (id, tombstone) => putCard(request, env, id, true, tombstone),
		});
	if (url.pathname === "/healthz")
		return response({ product: "capux", protocol: 1 });
	if (url.pathname === "/api/v1/shares" && request.method === "POST")
		return create(request, env);
	const match =
		/^\/api\/v1\/shares\/([a-f0-9-]{36})(?:\/(access|answers|comments|media|page|metadata|captions|brand|card|complete|parts\/(\d+)))?$/.exec(
			url.pathname,
		);
	if (match) {
		const [, id, action, part] = match;
		if (
			action === "page" &&
			["GET", "HEAD"].includes(request.method) &&
			request.headers.get("Sec-Fetch-Dest") === "document"
		)
			return new Response(null, {
				status: 302,
				headers: { Location: `/s/${id}` },
			});
		if (action === "answers")
			return recipientAnswers(request, env, id, () => load(env, id));
		if (action === "comments")
			return recipientComments(request, env, id, () => load(env, id));
		const writing =
			request.method === "DELETE" ||
			(request.method === "PUT" &&
				(action === "captions" || action === "card" || action === "brand")) ||
			action === "complete" ||
			part !== undefined;
		const who = writing ? await caller(request, env) : undefined;
		if (who?.publish) {
			const publishing =
				(request.method === "PUT" && part !== undefined) ||
				(request.method === "POST" && action === "complete");
			const own = publishing
				? await load(env, id).catch(() => undefined)
				: undefined;
			if (!own?.publishKey || !own.spaceSlug) return deny(request, env);
		}
		const share = await load(env, id);
		if (who && !(await equal(who.id, share.owner)))
			throw new HttpError(404, "Share unavailable.");
		if (request.method === "DELETE" && action === "captions") {
			await env.MEDIA.delete(`captions/${id}`);
			return new Response(null, { status: 204 });
		}
		if (request.method === "DELETE" && action === "card") {
			await env.MEDIA.delete(`cards/${id}`);
			return new Response(null, { status: 204 });
		}
		if (request.method === "DELETE" && !action) {
			await env.MEDIA.put(`revoked/${id}`, "revoked");
			if (!share.ready)
				await env.MEDIA.resumeMultipartUpload(
					`media/${id}`,
					share.uploadId,
				).abort();
			await env.MEDIA.delete([
				`media/${id}`,
				`captions/${id}`,
				`cards/${id}`,
				...Object.values(BRANDS).map((brand) => generatedCardKey(id, brand)),
			]);
			return new Response(null, { status: 204 });
		}
		if (request.method === "PUT" && action === "brand")
			return putBrand(request, env, share);
		if (request.method === "PUT" && action === "captions")
			return putCaptions(request, env, share);
		if (request.method === "PUT" && action === "card")
			return putShareCard(request, env, share);
		if (request.method === "GET" && action === "captions")
			return captions(request, env, share);
		if (request.method === "PUT" && part) {
			if (share.ready) throw new HttpError(409, "Share already published.");
			const number = Number(part);
			const count = Math.ceil(share.size / PART_SIZE);
			if (!Number.isInteger(number) || number < 1 || number > count)
				throw new HttpError(400, "Invalid part number.");
			const expected =
				number === count ? share.size - PART_SIZE * (count - 1) : PART_SIZE;
			const bytes = await boundedBody(request, PART_SIZE);
			if (bytes.length !== expected)
				throw new HttpError(400, "Incorrect part size.");
			return response(
				await env.MEDIA.resumeMultipartUpload(
					`media/${id}`,
					share.uploadId,
				).uploadPart(number, bytes),
			);
		}
		if (request.method === "POST" && action === "complete") {
			if (!share.ready) {
				const { parts } = await json(request);
				if (
					!Array.isArray(parts) ||
					parts.length !== Math.ceil(share.size / PART_SIZE) ||
					!parts.every(
						(item, index) =>
							item &&
							item.partNumber === index + 1 &&
							typeof item.etag === "string" &&
							item.etag.length < 256,
					)
				)
					throw new HttpError(
						400,
						"A complete ordered list of uploaded parts is required.",
					);
				const object = await env.MEDIA.resumeMultipartUpload(
					`media/${id}`,
					share.uploadId,
				).complete(parts);
				if (object.size !== share.size)
					throw new HttpError(409, "Uploaded size does not match.");
				await load(env, id);
				if (share.contentType === PAGE_TYPE) await publishPage(env, share);
				share.ready = true;
				await env.MEDIA.put(`shares/${id}.json`, JSON.stringify(share));
			}
			if (!share.spaceSlug) return response({ id, ready: true });
			const { space, version } = await attachVersion(
				env,
				share.spaceSlug,
				share.owner,
				share,
			);
			return response({
				id,
				ready: true,
				space: space.slug,
				version: version.n,
				link: spaceLink(shareOrigin(request, env), space.slug),
				expiresAt: space.expiresAt,
			});
		}
		if (request.method === "POST" && action === "access") {
			const token = await readable(request, share);
			const secure = url.protocol === "https:" ? "; Secure" : "";
			const lifetime =
				share.contentType === PAGE_TYPE
					? ""
					: `; Max-Age=${Math.floor((share.expiresAt - Date.now()) / 1000)}`;
			return new Response(null, {
				status: 204,
				headers: {
					"Set-Cookie": `capux_read=${token}; Path=/api/v1/shares/${id}/; HttpOnly${secure}; SameSite=Strict${lifetime}`,
				},
			});
		}
		if (["GET", "HEAD"].includes(request.method) && action === "media")
			return media(request, env, share);
		if (["GET", "HEAD"].includes(request.method) && action === "page")
			return servePage(request, env, share);
		if (request.method === "GET" && action === "metadata") {
			await readable(request, share);
			return response({
				id,
				title: share.title,
				contentType: share.contentType,
				size: share.size,
				expiresAt: share.expiresAt,
				captions: !!(await env.MEDIA.head(`captions/${id}`)),
				card: !!(await env.MEDIA.head(`cards/${id}`)),
				questions: !!share.questions?.length,
				comments: !!share.comments,
			});
		}
		throw new HttpError(405, "Method not allowed.");
	}
	if (url.pathname.startsWith("/api/")) throw new HttpError(404, "Not found.");
	const cardMatch = CARD_PATH.exec(url.pathname);
	if (cardMatch && ["GET", "HEAD"].includes(request.method))
		return cardImage(request, env, await livePreview(env, cardMatch[1]));
	const spaceCard = SPACE_CARD_PATH.exec(url.pathname)?.[1];
	if (spaceCard && ["GET", "HEAD"].includes(request.method))
		return cardImage(request, env, await spacePreview(env, spaceCard));
	const cleanPath = trimStray(url.pathname);
	if (cleanPath !== url.pathname && VIEWER_PATH.test(cleanPath))
		return new Response(null, {
			status: 302,
			headers: { Location: cleanPath },
		});
	const viewerId = VIEWER_PATH.exec(url.pathname)?.[1];
	const spaceSlug = SPACE_PATH.exec(url.pathname)?.[1];
	const spaceView = !!spaceSlug && validSlug(spaceSlug);
	if (
		!spaceView &&
		cleanPath !== url.pathname &&
		SPACE_PATH.test(cleanPath) &&
		validSlug(cleanPath.slice(1))
	)
		return new Response(null, {
			status: 302,
			headers: { Location: cleanPath },
		});
	if (viewerId || spaceView) url.pathname = "/viewer.html";
	if (rewindPage(url.pathname)) url.pathname = "/rewind.html";
	if (url.pathname === "/") url.pathname = "/index.html";
	if (url.pathname === "/favicon.ico") url.pathname = "/icon.png";
	const asset = await env.ASSETS.fetch(new Request(url, request));
	if (!url.pathname.endsWith(".html") || !asset.ok) return asset;
	const headers = new Headers(asset.headers);
	headers.delete("content-length");
	headers.delete("etag");
	const preview = viewerId
		? await livePreview(env, viewerId)
		: spaceView && spaceSlug
			? await spacePreview(env, spaceSlug)
			: undefined;
	const brand =
		spaceView && spaceSlug
			? await slugBrand(env, spaceSlug)
			: viewerId
				? (preview?.brand ?? (await shareBrand(env, viewerId)))
				: DEFAULT_BRAND;
	const page = new Response(fillBrand(await asset.text(), brand, url.origin), {
		status: asset.status,
		headers,
	});
	if (preview) return withPreview(page, url.origin, preview);
	return spaceView && spaceSlug
		? withSlugPreview(page, spaceSlug, brand)
		: page;
}

export default {
	async fetch(request, env) {
		let result: Response;
		try {
			result = await route(request, env);
		} catch (error) {
			const pageSlug = PAGE_PATH.exec(new URL(request.url).pathname)?.[1];
			if (error instanceof HttpError && pageSlug !== undefined)
				result = unavailablePage(
					error.status,
					pageSlug.startsWith("spaces/")
						? await slugBrand(env, pageSlug.slice("spaces/".length))
						: DEFAULT_BRAND,
				);
			else if (error instanceof HttpError)
				result = response({ error: error.message }, error.status);
			else {
				console.error(
					JSON.stringify({
						event: "sharing_failed",
						type: error instanceof Error ? error.name : "unknown",
					}),
				);
				result = response(
					{ error: "Sharing request failed. Your local recording is safe." },
					500,
				);
			}
		}
		const secured = new Response(result.body, result);
		// On HTML, no-transform keeps the zone's Web Analytics from injecting its
		// beacon, which the CSP blocks. It also stops Cloudflare compressing, so
		// other responses go without it.
		secured.headers.set(
			"Cache-Control",
			/^text\/html\b/i.test(result.headers.get("Content-Type") ?? "")
				? "private, no-store, no-transform"
				: "private, no-store",
		);
		secured.headers.set("Referrer-Policy", "no-referrer");
		secured.headers.set("X-Content-Type-Options", "nosniff");
		const pathname = new URL(request.url).pathname;
		if (
			!(
				PAGE_RESPONSE_PATH.test(pathname) &&
				result.headers.has("Content-Security-Policy")
			)
		)
			secured.headers.set(
				"Content-Security-Policy",
				rewindPage(pathname) ? REWIND_CSP : CSP,
			);
		return secured;
	},
} satisfies ExportedHandler<RuntimeEnv>;
