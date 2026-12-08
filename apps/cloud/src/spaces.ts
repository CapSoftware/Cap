import { answerToken, recipientAnswers } from "./answers";
import {
	COMMENT_LIMITS,
	type CommentAuthor,
	type CommentBinding,
	parseCommentBinding,
	recipientComments,
} from "./comments";
import {
	bearer,
	boundedBody,
	equal,
	HttpError,
	hash,
	response,
} from "./shared";

export interface SpaceVersion {
	n: number;
	shareId: string;
	publishedAt: number;
}

interface Reader {
	id: string;
	name: string;
	keyHash: string;
	answerHash: string;
	createdAt: number;
	revokedAt?: number;
}

export interface Space {
	id: string;
	slug: string;
	owner: string;
	title: string;
	description?: string;
	keyHash: string;
	answerHash: string;
	readers: Reader[];
	versions: SpaceVersion[];
	comments?: CommentBinding;
	days: number;
	createdAt: number;
	expiresAt: number;
	publishKey?: true;
}

export interface SpaceShare {
	id: string;
	ready: boolean;
	contentType: string;
	size: number;
	pageCsp?: string;
	questions?: { askId: string; choices: string[]; allowText: boolean }[];
	comments?: CommentBinding;
	title: string;
	description?: string;
}

export interface SpaceDeps {
	MEDIA: R2Bucket;
	SPACE_LIMIT?: RateLimit;
	COMMENT_LIMIT?: RateLimit;
	ANSWER_LIMIT?: RateLimit;
	PUBLISH_LIMIT?: RateLimit;
}

export interface Caller {
	id: string;
	publish: boolean;
}

export type PublishComments = Omit<CommentBinding, "contact">;

export interface SpaceRoutes {
	caller: () => Promise<Caller>;
	deny: () => Promise<never>;
	publishComments?: PublishComments;
	origin: string;
	loadShare: (id: string) => Promise<SpaceShare>;
	servePage: (share: SpaceShare, method: string) => Promise<Response>;
	serveVideo: (share: SpaceShare) => Promise<Response>;
	downloadPage: (share: SpaceShare) => Promise<Response>;
	putCard: (id: string, tombstone: string) => Promise<Response>;
}

const UNAVAILABLE = "Space unavailable.";
const VIDEO = "video/mp4";
export const SLUG = /^[a-z][a-z0-9]*(?:-[a-z0-9]+)*$/;
const SLUG_LENGTH = { min: 3, max: 40 };
// Paths the Worker or its assets already answer at the top level.
const RESERVED = new Set([
	"api",
	"card",
	"favicon",
	"healthz",
	"icon",
	"index",
	"rewind",
	"s",
	"spaces",
	"style",
	"vendor",
	"viewer",
]);
export const KEY = /^[0-9A-Za-z]{22}$/;
const READER_ID = /^[a-f0-9]{8}$/;
const NAME_LIMIT = 80;
const TITLE_LIMIT = 240;
const READER_LIMIT = 50;
const DEFAULT_DAYS = 30;
const BASE62 = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
const BODY_LIMIT = 16 * 1024;

export const validSlug = (slug: string) =>
	slug.length >= SLUG_LENGTH.min &&
	slug.length <= SLUG_LENGTH.max &&
	SLUG.test(slug) &&
	!RESERVED.has(slug);

const spaceObject = (slug: string) => `spaces/${slug}.json`;
const tombstone = (slug: string) => `revoked-spaces/${slug}`;

// 128 random bits as exactly 22 base62 digits (62^22 > 2^128).
export function spaceKey(): string {
	let value = 0n;
	for (const byte of crypto.getRandomValues(new Uint8Array(16)))
		value = (value << 8n) | BigInt(byte);
	let out = "";
	for (let i = 0; i < 22; i += 1) {
		out = BASE62[Number(value % 62n)] + out;
		value /= 62n;
	}
	return out;
}

const readerId = () =>
	Array.from(crypto.getRandomValues(new Uint8Array(4)), (byte) =>
		byte.toString(16).padStart(2, "0"),
	).join("");

function plainLine(value: unknown, limit: number, label: string): string {
	if (
		typeof value !== "string" ||
		// biome-ignore lint/suspicious/noControlCharactersInRegex: refusing control characters is the point
		/[\u0000-\u001f\u007f-\u009f‪-‮⁦-⁩]/.test(value) ||
		!value.trim() ||
		value.trim().length > limit
	)
		throw new HttpError(
			400,
			`${label} is one plain line of at most ${limit} characters.`,
		);
	return value.trim();
}

async function readJson(request: Request): Promise<Record<string, unknown>> {
	try {
		const value: unknown = JSON.parse(
			new TextDecoder("utf-8", { fatal: true, ignoreBOM: false }).decode(
				await boundedBody(request, BODY_LIMIT),
			),
		);
		if (typeof value !== "object" || value === null || Array.isArray(value))
			throw new Error();
		return value as Record<string, unknown>;
	} catch (error) {
		if (error instanceof HttpError) throw error;
		throw new HttpError(400, "Invalid JSON request.");
	}
}

export function spaceLink(origin: string, slug: string, key?: string): string {
	return `${origin}/${slug}${key ? `#${key}` : ""}`;
}

async function stored(
	env: SpaceDeps,
	slug: string,
): Promise<{ space: Space; etag: string } | undefined> {
	if (!validSlug(slug)) return;
	if (await env.MEDIA.head(tombstone(slug))) return;
	const object = await env.MEDIA.get(spaceObject(slug));
	if (!object) return;
	return { space: await object.json<Space>(), etag: object.etag };
}

export async function loadSpace(
	env: SpaceDeps,
	slug: string,
): Promise<{ space: Space; etag: string }> {
	const found = await stored(env, slug);
	if (!found || found.space.expiresAt <= Date.now())
		throw new HttpError(404, UNAVAILABLE);
	return found;
}

async function ownedSpace(
	env: SpaceDeps,
	slug: string,
	ownerId: string,
	{ expired = false } = {},
): Promise<{ space: Space; etag: string }> {
	const found = expired ? await stored(env, slug) : await loadSpace(env, slug);
	if (!found || !(await equal(ownerId, found.space.owner)))
		throw new HttpError(404, UNAVAILABLE);
	return found;
}

const liveReaders = (space: Space) =>
	space.readers.filter((reader) => reader.revokedAt === undefined);

const NO_HASH = "0".repeat(64);

// Stands in for a slug with no live space, so a guess costs the same work and
// gets the same answer whether or not the slug exists.
const PLACEHOLDER: Space = {
	id: "00000000-0000-4000-8000-000000000000",
	slug: "placeholder",
	owner: "",
	title: "",
	keyHash: NO_HASH,
	answerHash: NO_HASH,
	readers: [],
	versions: [],
	days: 1,
	createdAt: 0,
	expiresAt: 0,
};

// The same number of comparisons runs for every space, whatever its readers,
// with no early return, so timing says neither whether the slug exists nor
// which credential matched.
async function match(
	space: Space,
	digest: string,
	field: "keyHash" | "answerHash",
): Promise<CommentAuthor | undefined> {
	const readers = liveReaders(space);
	let found: CommentAuthor | undefined;
	if (await equal(digest, space[field])) found = {};
	for (let slot = 0; slot < READER_LIMIT; slot += 1) {
		const reader = readers[slot];
		const same = await equal(digest, reader ? reader[field] : NO_HASH);
		if (same && reader && !found)
			found = { by: reader.id, contact: reader.name };
	}
	return found;
}

const liveSpace = (found: { space: Space } | undefined) =>
	found && found.space.expiresAt > Date.now() ? found.space : undefined;

// What anyone holding the link's path may learn, for its link preview.
export const publicSpace = async (
	env: SpaceDeps,
	slug: string,
): Promise<Space | undefined> => liveSpace(await stored(env, slug));

const readerOf = async (space: Space, key: string) =>
	KEY.test(key) ? match(space, await hash(key), "keyHash") : undefined;

const answerAuthorOf = async (space: Space, token: string) =>
	/^[0-9a-f]{64}$/.test(token)
		? match(space, await hash(token), "answerHash")
		: undefined;

function cookieKey(request: Request): string {
	return (
		request.headers
			.get("Cookie")
			?.split(";")
			.map((value) => value.trim())
			.find((value) => value.startsWith("capux_read="))
			?.slice(11) ?? ""
	);
}

async function readerFor(
	env: SpaceDeps,
	request: Request,
	slug: string,
): Promise<{ space: Space; author: CommentAuthor; key: string }> {
	const key = bearer(request) || cookieKey(request);
	const space = liveSpace(await stored(env, slug));
	const author = await readerOf(space ?? PLACEHOLDER, key);
	if (!space || !author) throw new HttpError(404, UNAVAILABLE);
	return { space, author, key };
}

async function limited(env: SpaceDeps, request: Request): Promise<void> {
	const ip = request.headers.get("CF-Connecting-IP") ?? "unknown";
	const outcome = await env.SPACE_LIMIT?.limit({ key: ip });
	if (outcome?.success === false)
		throw new HttpError(429, "Too many requests. Wait a minute.");
}

export async function publishLimited(env: SpaceDeps): Promise<void> {
	const outcome = await env.PUBLISH_LIMIT?.limit({ key: "publish-key" });
	if (outcome?.success === false)
		throw new HttpError(429, "Too many requests. Wait a minute.");
}

// A leaked publish key must not write to arbitrary zm items, so its spaces
// take the one binding the server is configured with; the caller names only
// the contact.
function publishBinding(
	value: unknown,
	fixed: PublishComments | undefined,
): CommentBinding | undefined {
	if (value === undefined) return;
	if (!fixed)
		throw new HttpError(400, "Comments are not configured for this key.");
	if (
		typeof value !== "object" ||
		value === null ||
		Array.isArray(value) ||
		Object.keys(value).some((field) => field !== "contact")
	)
		throw new HttpError(400, "With this key, comments take only a contact.");
	return parseCommentBinding({
		...fixed,
		contact: (value as { contact?: unknown }).contact,
	});
}

export async function createSpace(
	request: Request,
	env: SpaceDeps,
	who: Caller,
	origin: string,
	fixed?: PublishComments,
): Promise<Response> {
	if (who.publish) await publishLimited(env);
	const ownerId = who.id;
	const body = await readJson(request);
	const slug = body.slug;
	if (typeof slug !== "string" || !validSlug(slug))
		throw new HttpError(
			400,
			`A slug is ${SLUG_LENGTH.min} to ${SLUG_LENGTH.max} lowercase letters, digits and single hyphens, starting with a letter, and not ${[...RESERVED].join(", ")}.`,
		);
	const title = plainLine(body.title, TITLE_LIMIT, "A title");
	const description =
		body.description === undefined
			? undefined
			: plainLine(body.description, 200, "A description");
	const days = body.expiresInDays ?? DEFAULT_DAYS;
	if (
		typeof days !== "number" ||
		!Number.isInteger(days) ||
		days < 1 ||
		days > 30
	)
		throw new HttpError(400, "A space lasts 1 to 30 days after each publish.");
	const comments = who.publish
		? publishBinding(body.comments, fixed)
		: body.comments === undefined
			? undefined
			: parseCommentBinding(body.comments);
	if (await env.MEDIA.head(tombstone(slug)))
		throw new HttpError(409, "That slug is taken. Choose another.");
	const key = spaceKey();
	const now = Date.now();
	const space: Space = {
		id: crypto.randomUUID(),
		slug,
		owner: ownerId,
		title,
		...(description ? { description } : {}),
		keyHash: await hash(key),
		answerHash: await hash(await answerToken(key)),
		readers: [],
		versions: [],
		...(comments ? { comments } : {}),
		days,
		createdAt: now,
		expiresAt: now + days * 86400000,
		...(who.publish ? { publishKey: true as const } : {}),
	};
	const written = await env.MEDIA.put(
		spaceObject(slug),
		JSON.stringify(space),
		{ onlyIf: { etagDoesNotMatch: "*" } },
	);
	if (!written) throw new HttpError(409, "That slug is taken. Choose another.");
	return response(
		{
			slug,
			id: space.id,
			url: spaceLink(origin, slug, key),
			path: `/${slug}`,
			expiresAt: space.expiresAt,
		},
		201,
	);
}

async function update(
	env: SpaceDeps,
	slug: string,
	ownerId: string,
	change: (space: Space) => Space,
): Promise<Space> {
	for (let attempt = 0; attempt < 5; attempt += 1) {
		const { space, etag } = await ownedSpace(env, slug, ownerId);
		const next = change(space);
		const written = await env.MEDIA.put(
			spaceObject(slug),
			JSON.stringify(next),
			{ onlyIf: { etagMatches: etag } },
		);
		if (written) {
			if (await env.MEDIA.head(tombstone(slug)))
				throw new HttpError(404, UNAVAILABLE);
			return next;
		}
	}
	throw new HttpError(409, "The space changed meanwhile. Try again.");
}

function ownerView(space: Space, origin: string) {
	return {
		id: space.id,
		slug: space.slug,
		title: space.title,
		description: space.description ?? null,
		path: `/${space.slug}`,
		link: spaceLink(origin, space.slug),
		comments: space.comments ?? null,
		publishKey: space.publishKey ?? false,
		days: space.days,
		createdAt: space.createdAt,
		expiresAt: space.expiresAt,
		current: space.versions.at(-1)?.n ?? null,
		versions: space.versions,
		readers: space.readers.map((reader) => ({
			id: reader.id,
			name: reader.name,
			createdAt: reader.createdAt,
			revokedAt: reader.revokedAt ?? null,
		})),
	};
}

async function addReader(
	request: Request,
	env: SpaceDeps,
	slug: string,
	ownerId: string,
	origin: string,
): Promise<Response> {
	const name = plainLine((await readJson(request)).name, NAME_LIMIT, "A name");
	const key = spaceKey();
	const reader: Reader = {
		id: readerId(),
		name,
		keyHash: await hash(key),
		answerHash: await hash(await answerToken(key)),
		createdAt: Date.now(),
	};
	await update(env, slug, ownerId, (space) => {
		if (space.readers.length >= READER_LIMIT)
			throw new HttpError(409, `A space has at most ${READER_LIMIT} readers.`);
		if (space.readers.some((each) => each.id === reader.id))
			throw new HttpError(409, "Try again.");
		return { ...space, readers: [...space.readers, reader] };
	});
	return response(
		{
			id: reader.id,
			name,
			url: spaceLink(origin, slug, key),
		},
		201,
	);
}

async function revokeReader(
	env: SpaceDeps,
	slug: string,
	ownerId: string,
	id: string,
): Promise<Response> {
	await update(env, slug, ownerId, (space) => {
		if (!space.readers.some((reader) => reader.id === id))
			throw new HttpError(404, "No such reader.");
		return {
			...space,
			readers: space.readers.map((reader) =>
				reader.id === id && reader.revokedAt === undefined
					? { ...reader, revokedAt: Date.now() }
					: reader,
			),
		};
	});
	return new Response(null, { status: 204 });
}

async function revokeSpace(
	env: SpaceDeps,
	slug: string,
	ownerId: string,
): Promise<Response> {
	const { space } = await ownedSpace(env, slug, ownerId, { expired: true });
	await env.MEDIA.put(tombstone(slug), "revoked");
	for (const version of space.versions) {
		await env.MEDIA.put(`revoked/${version.shareId}`, "revoked");
		await env.MEDIA.delete([
			`media/${version.shareId}`,
			`captions/${version.shareId}`,
			`cards/${version.shareId}`,
			`generated-cards/${version.shareId}`,
		]);
	}
	for (const prefix of ["comments", "comment-voice", "answers"])
		await deletePrefix(env, `${prefix}/${space.id}/`);
	await env.MEDIA.delete([spaceObject(slug), `cards/${space.id}`]);
	await deletePrefix(env, `generated-cards/${space.id}-`);
	return new Response(null, { status: 204 });
}

async function deletePrefix(env: SpaceDeps, prefix: string): Promise<void> {
	for (;;) {
		const page = await env.MEDIA.list({ prefix, limit: 1000 });
		if (!page.objects.length) return;
		await env.MEDIA.delete(page.objects.map((object) => object.key));
		if (!page.truncated) return;
	}
}

// A version share's own record names its space; it is checked here rather
// than trusted, so a share cannot attach itself to another owner's space.
export async function checkPublishable(
	env: SpaceDeps,
	slug: unknown,
	ownerId: string,
): Promise<Space> {
	if (typeof slug !== "string" || !validSlug(slug))
		throw new HttpError(400, "Name an existing space by its slug.");
	return (await ownedSpace(env, slug, ownerId)).space;
}

// R2's retention rule counts from each object's last write, so publishing
// rewrites the comments still waiting for a reply to keep them past 31 days.
const REFRESH_LIMIT = COMMENT_LIMITS.waitingPerSpace;

async function refreshWaiting(env: SpaceDeps, space: Space): Promise<void> {
	let cursor: string | undefined;
	let rewritten = 0;
	do {
		const page = await env.MEDIA.list({
			prefix: `comments/${space.id}/`,
			cursor,
			include: ["customMetadata"],
		});
		for (const object of page.objects) {
			if (object.customMetadata?.state === "addressed") continue;
			if (rewritten >= REFRESH_LIMIT) return;
			rewritten += 1;
			const current = await env.MEDIA.get(object.key);
			if (!current) continue;
			await env.MEDIA.put(object.key, await current.arrayBuffer(), {
				customMetadata: current.customMetadata,
				onlyIf: { etagMatches: current.etag },
			});
		}
		cursor = page.truncated ? page.cursor : undefined;
	} while (cursor);
}

// An uploaded preview image outlives the retention rule the same way.
async function refreshCard(env: SpaceDeps, space: Space): Promise<void> {
	const key = `cards/${space.id}`;
	const card = await env.MEDIA.get(key);
	if (!card) return;
	await env.MEDIA.put(key, await card.arrayBuffer(), {
		httpMetadata: card.httpMetadata,
		customMetadata: card.customMetadata,
		onlyIf: { etagMatches: card.etag },
	});
}

export async function attachVersion(
	env: SpaceDeps,
	slug: string,
	ownerId: string,
	share: SpaceShare,
): Promise<{ space: Space; version: SpaceVersion }> {
	let version: SpaceVersion | undefined;
	const space = await update(env, slug, ownerId, (current) => {
		const existing = current.versions.find((each) => each.shareId === share.id);
		version = existing ?? {
			n: (current.versions.at(-1)?.n ?? 0) + 1,
			shareId: share.id,
			publishedAt: Date.now(),
		};
		if (existing) return current;
		return {
			...current,
			title: share.title,
			...(share.description ? { description: share.description } : {}),
			...(share.comments ? { comments: share.comments } : {}),
			versions: [...current.versions, version],
			expiresAt: Date.now() + current.days * 86400000,
		};
	});
	if (!version) throw new HttpError(500, "The version was not recorded.");
	// The version is already live; a storage error while extending comment
	// retention must not fail the publish and leave the client revoking it.
	await refreshCard(env, space).catch(() => undefined);
	await refreshWaiting(env, space).catch(() => undefined);
	return { space, version };
}

async function current(
	space: Space,
	routes: SpaceRoutes,
): Promise<{ share: SpaceShare; version: SpaceVersion }> {
	// A version whose share was revoked (a failed publish cleans up after
	// itself) falls back to the one before it rather than darkening the space.
	for (const version of [...space.versions].reverse()) {
		const share = await routes
			.loadShare(version.shareId)
			.catch(() => undefined);
		if (share?.ready) return { share, version };
	}
	throw new HttpError(404, UNAVAILABLE);
}

function recipientShare(
	space: Space,
	share: SpaceShare,
	version: SpaceVersion,
	author: CommentAuthor,
) {
	return {
		id: space.id,
		ready: true,
		...(space.comments ? { comments: space.comments } : {}),
		...(share.questions ? { questions: share.questions } : {}),
		space: {
			slug: space.slug,
			version: version.n,
			publishedAt: version.publishedAt,
		},
		...(share.contentType === VIDEO ? { film: true as const } : {}),
		authorize: async () => author,
	};
}

// A film's bytes are fetched many times while it plays and seeks, so a good
// key is never counted against the address's limit; only a failed one is,
// which still slows guessing. Any version still in the space can be read, so
// a tab left open on an older version keeps playing it after a new publish.
async function filmFile(
	request: Request,
	env: SpaceDeps,
	slug: string,
	file: string,
	number: string,
	routes: SpaceRoutes,
): Promise<Response> {
	if (!["GET", "HEAD"].includes(request.method))
		throw new HttpError(405, "Method not allowed.");
	let space: Space;
	try {
		({ space } = await readerFor(env, request, slug));
	} catch (error) {
		await limited(env, request);
		throw error;
	}
	const version = space.versions.find((each) => each.n === Number(number));
	const share = version
		? await routes.loadShare(version.shareId).catch(() => undefined)
		: undefined;
	if (!share?.ready || share.contentType !== VIDEO)
		throw new HttpError(404, UNAVAILABLE);
	if (file === "media") return routes.serveVideo(share);
	const captions = await env.MEDIA.get(`captions/${share.id}`);
	if (!captions) throw new HttpError(404, UNAVAILABLE);
	return new Response(request.method === "HEAD" ? null : captions.body, {
		headers: { "Content-Type": "text/vtt; charset=utf-8" },
	});
}

export async function spaces(
	request: Request,
	env: SpaceDeps,
	url: URL,
	routes: SpaceRoutes,
): Promise<Response> {
	if (url.pathname === "/api/v1/spaces") {
		if (request.method !== "POST")
			throw new HttpError(405, "Method not allowed.");
		return createSpace(
			request,
			env,
			await routes.caller(),
			routes.origin,
			routes.publishComments,
		);
	}
	const found =
		/^\/api\/v1\/spaces\/([a-z0-9-]{1,40})(?:\/(access|metadata|page|card|comments|answers|readers(?:\/([a-f0-9]{8}))?|versions\/(\d{1,6})|(media|captions)\/(\d{1,6})))?$/.exec(
			url.pathname,
		);
	if (!found) throw new HttpError(404, "Not found.");
	const [, slug, action, reader, versionNumber, film, filmVersion] = found;
	if (film) return filmFile(request, env, slug, film, filmVersion, routes);
	if (
		!action ||
		action === "card" ||
		action.startsWith("readers") ||
		versionNumber
	) {
		const who = await routes.caller();
		if (who.publish) {
			const own =
				action === "card" && request.method === "PUT"
					? await ownedSpace(env, slug, who.id).catch(() => undefined)
					: undefined;
			if (!own?.space.publishKey) return routes.deny();
			return routes.putCard(own.space.id, tombstone(slug));
		}
		const ownerId = who.id;
		if (!action && request.method === "GET")
			return response(
				ownerView((await ownedSpace(env, slug, ownerId)).space, routes.origin),
			);
		if (!action && request.method === "DELETE")
			return revokeSpace(env, slug, ownerId);
		if (action === "card" && ["PUT", "DELETE"].includes(request.method)) {
			const { space } = await ownedSpace(env, slug, ownerId);
			if (request.method === "PUT")
				return routes.putCard(space.id, tombstone(slug));
			await env.MEDIA.delete(`cards/${space.id}`);
			return new Response(null, { status: 204 });
		}
		if (action === "readers" && request.method === "POST")
			return addReader(request, env, slug, ownerId, routes.origin);
		if (reader && READER_ID.test(reader) && request.method === "DELETE")
			return revokeReader(env, slug, ownerId, reader);
		if (versionNumber && request.method === "GET") {
			const { space } = await ownedSpace(env, slug, ownerId);
			const version = space.versions.find(
				(each) => each.n === Number(versionNumber),
			);
			if (!version) throw new HttpError(404, "No such version.");
			return routes.downloadPage(await routes.loadShare(version.shareId));
		}
		throw new HttpError(405, "Method not allowed.");
	}
	if (action === "comments" || action === "answers") {
		// The key is checked before anything about the space, and every failure
		// is the same 404, so these routes cannot tell a guesser that a slug is
		// live or whether its page takes comments or questions.
		const load = async () => {
			await limited(env, request);
			const space = liveSpace(await stored(env, slug));
			const author = await answerAuthorOf(
				space ?? PLACEHOLDER,
				bearer(request),
			);
			if (!space || !author) throw new HttpError(404, UNAVAILABLE);
			const { share, version } = await current(space, routes);
			const view = recipientShare(space, share, version, author);
			if (action === "comments" ? !view.comments : !view.questions?.length)
				throw new HttpError(404, UNAVAILABLE);
			return view;
		};
		return action === "comments"
			? recipientComments(request, env, slug, load)
			: recipientAnswers(request, env, slug, load);
	}
	if (
		action === "page" &&
		["GET", "HEAD"].includes(request.method) &&
		request.headers.get("Sec-Fetch-Dest") === "document"
	)
		return new Response(null, {
			status: 302,
			headers: { Location: `/${slug}` },
		});
	await limited(env, request);
	const { space, author, key } = await readerFor(env, request, slug);
	if (action === "access" && request.method === "POST") {
		const secure = url.protocol === "https:" ? "; Secure" : "";
		return new Response(null, {
			status: 204,
			headers: {
				"Set-Cookie": `capux_read=${key}; Path=/api/v1/spaces/${slug}/; HttpOnly${secure}; SameSite=Strict`,
			},
		});
	}
	const { share, version } = await current(space, routes);
	if (action === "metadata" && request.method === "GET")
		return response({
			slug,
			title: space.title,
			contentType: share.contentType,
			version: version.n,
			publishedAt: version.publishedAt,
			expiresAt: space.expiresAt,
			questions: !!share.questions?.length && !author.by,
			comments: !!space.comments,
			captions:
				share.contentType === VIDEO &&
				!!(await env.MEDIA.head(`captions/${share.id}`)),
			reader: author.contact ?? null,
		});
	if (action === "page" && ["GET", "HEAD"].includes(request.method))
		return routes.servePage(share, request.method);
	throw new HttpError(405, "Method not allowed.");
}
