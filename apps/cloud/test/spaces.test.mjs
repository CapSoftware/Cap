import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { after, before, test } from "node:test";
import { fileURLToPath } from "node:url";
import { convertV4MiniflareOptions, Miniflare } from "miniflare";
import {
	commentBody,
	findReply,
	marker,
	relayComments,
	relayReplies,
} from "../scripts/notes-relay.mjs";
import {
	createSpace,
	publishSpace,
	replyTo,
	shareHtml,
	spaceReader,
} from "../scripts/questions.mjs";

let runtime;
const owner = "synthetic-owner-token-with-at-least-32-bytes";
const ownerHeaders = { Authorization: `Bearer ${owner}` };
const ORIGIN = "https://sharing.test";
const encoder = new TextEncoder();
const BINDING = {
	workItem: "zm-test9",
	project: "zm",
	contact: "Synthetic Contact",
};
const MACHINES = new Set(["owner-mac"]);
const PNG_SIGNATURE = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
const pngOf = (width, height, extra = 0) => {
	const bytes = new Uint8Array(33 + extra);
	bytes.set(PNG_SIGNATURE);
	const view = new DataView(bytes.buffer);
	view.setUint32(8, 13);
	bytes.set(new TextEncoder().encode("IHDR"), 12);
	view.setUint32(16, width);
	view.setUint32(20, height);
	return Buffer.from(bytes);
};
const meta = (html, key, name) =>
	new RegExp(`<meta ${key}="${name}" content="([^"]*)">`).exec(html)?.[1];
let nextIp = 1;
const freshIp = () => `198.51.100.${nextIp++}`;
let nextSlug = 1;
const freshSlug = () => `synthetic-space-${nextSlug++}`;

before(async () => {
	runtime = new Miniflare(
		convertV4MiniflareOptions({
			name: "spaces-test",
			modules: true,
			scriptPath: fileURLToPath(new URL("../dist/index.js", import.meta.url)),
			compatibilityDate: "2026-10-25",
			r2Buckets: ["MEDIA"],
			assets: {
				routerConfig: { has_user_worker: true },
				assetConfig: { html_handling: "none" },
				directory: fileURLToPath(new URL("../public", import.meta.url)),
				binding: "ASSETS",
				run_worker_first: true,
			},
			ratelimits: {
				SPACE_LIMIT: { namespace_id: "5", simple: { limit: 40, period: 60 } },
			},
			bindings: { UPLOAD_TOKEN: owner },
		}),
	);
});
after(async () => runtime?.dispose());

const request = (path, init = {}) =>
	runtime.dispatchFetch(`${ORIGIN}${path}`, { redirect: "manual", ...init });

const api = async (path, init = {}) => {
	const response = await request(path, {
		...init,
		headers: {
			...ownerHeaders,
			...(typeof init.body === "string"
				? { "Content-Type": "application/json" }
				: {}),
			...init.headers,
		},
	});
	if (init.raw && response.ok) return response.arrayBuffer();
	const body = response.status === 204 ? {} : await response.json();
	if (!response.ok) {
		const error = new Error(`${response.status} ${body.error}`);
		error.status = response.status;
		throw error;
	}
	return body;
};

const answerToken = (key) =>
	createHash("sha256").update(`share-answer/1:${key}`).digest("hex");

const page = (text) =>
	encoder.encode(`<!doctype html><title>x</title><p>${text}</p>`);

async function newSpace(extra = {}) {
	const slug = freshSlug();
	const created = await createSpace(api, {
		slug,
		title: "Synthetic schedule",
		comments: BINDING,
		...extra,
	});
	return { slug, key: created.url.split("#")[1], created };
}

async function multipart(form) {
	const encoded = new Request("https://encode.test/", {
		method: "POST",
		body: form,
	});
	return {
		body: Buffer.from(await encoded.arrayBuffer()),
		type: encoded.headers.get("Content-Type"),
	};
}

async function comment(slug, key, fields) {
	const form = new FormData();
	for (const [name, value] of Object.entries(fields)) form.set(name, value);
	const { body, type } = await multipart(form);
	return request(`/api/v1/spaces/${slug}/comments`, {
		method: "POST",
		headers: {
			Origin: "null",
			"CF-Connecting-IP": freshIp(),
			Authorization: `Bearer ${answerToken(key)}`,
			"Content-Type": type,
		},
		body,
	});
}

async function readComments(slug, key) {
	const response = await request(`/api/v1/spaces/${slug}/comments`, {
		headers: {
			Origin: "null",
			"CF-Connecting-IP": freshIp(),
			Authorization: `Bearer ${answerToken(key)}`,
		},
	});
	return { status: response.status, body: await response.json() };
}

const keyed = (slug, key, action, init = {}) =>
	request(`/api/v1/spaces/${slug}/${action}`, {
		...init,
		headers: {
			"CF-Connecting-IP": freshIp(),
			Authorization: `Bearer ${key}`,
			...init.headers,
		},
	});

function fakeZm() {
	const history = new Map();
	const zm = (args) => {
		const split = args.indexOf("--");
		const [item, body] = args.slice(split + 1);
		if (args[1] === "comments")
			return { ok: true, output: JSON.stringify(history.get(item) ?? []) };
		if (args[1] === "comment") {
			history.set(item, [...(history.get(item) ?? []), { body }]);
			return { ok: true, output: "{}" };
		}
		return { ok: false, output: "unknown" };
	};
	const post = (item, body, author = "owner-mac/a1b2c3d4") =>
		history.set(item, [...(history.get(item) ?? []), { author, body }]);
	return { zm, history, post };
}

test("spaces: slugs are checked, reserved names refused, and a slug is taken once", async () => {
	for (const slug of [
		"ab",
		"Upper",
		"-lead",
		"a--b",
		"trail-",
		"api",
		"s",
		"x".repeat(41),
		"has.dot",
	]) {
		await assert.rejects(
			createSpace(api, { slug, title: "t" }),
			(error) => error.status === 400,
			slug,
		);
	}
	const { slug, key, created } = await newSpace();
	assert.match(key, /^[0-9A-Za-z]{22}$/);
	assert.equal(created.url, `${ORIGIN}/${slug}#${key}`);
	await assert.rejects(
		createSpace(api, { slug, title: "again" }),
		(error) => error.status === 409,
	);
	const noOwner = await request("/api/v1/spaces", {
		method: "POST",
		body: JSON.stringify({ slug: freshSlug(), title: "t" }),
	});
	assert.equal(noOwner.status, 401);
});

test("spaces: the key is kept only as a hash and keys are distinct", async () => {
	const { slug, key } = await newSpace();
	const bucket = await runtime.getR2Bucket("MEDIA");
	const record = await (await bucket.get(`spaces/${slug}.json`)).text();
	assert.equal(record.includes(key), false);
	assert.equal(
		JSON.parse(record).keyHash,
		createHash("sha256").update(key).digest("hex"),
	);
	const keys = new Set();
	for (let i = 0; i < 20; i += 1) keys.add((await newSpace()).key);
	assert.equal(keys.size, 20);
});

test("spaces: publish, read with the key, and an unknown slug looks the same as a wrong key", async () => {
	const { slug, key } = await newSpace();
	const before = await keyed(slug, key, "metadata");
	assert.equal(before.status, 404, "nothing published yet");
	const v1 = await publishSpace(api, ORIGIN, slug, page("Version one"));
	assert.equal(v1.version, 1);
	assert.equal(v1.link, `${ORIGIN}/${slug}`);
	const access = await keyed(slug, key, "access", { method: "POST" });
	assert.equal(access.status, 204);
	const cookie = access.headers.get("Set-Cookie");
	assert.match(
		cookie,
		new RegExp(
			`^capux_read=${key}; Path=/api/v1/spaces/${slug}/; HttpOnly; Secure; SameSite=Strict$`,
		),
	);
	const meta = await (await keyed(slug, key, "metadata")).json();
	assert.equal(meta.version, 1);
	assert.equal(meta.title, "Synthetic schedule");
	assert.equal(meta.comments, true);
	const shown = await request(`/api/v1/spaces/${slug}/page`, {
		headers: { Cookie: `capux_read=${key}`, "CF-Connecting-IP": freshIp() },
	});
	assert.equal(shown.status, 200);
	assert.match(await shown.text(), /Version one/);
	assert.match(
		shown.headers.get("Content-Security-Policy"),
		/sandbox allow-scripts allow-forms/,
	);
	const wrong = await keyed(slug, "A".repeat(22), "metadata");
	const unknown = await keyed("no-such-space", key, "metadata");
	assert.equal(wrong.status, 404);
	assert.equal(unknown.status, 404);
	assert.deepEqual(await wrong.json(), await unknown.json());
	const top = await request(`/api/v1/spaces/${slug}/page`, {
		headers: { "Sec-Fetch-Dest": "document" },
	});
	assert.equal(top.status, 302);
	assert.equal(top.headers.get("Location"), `/${slug}`);
});

test("spaces: the viewer at /slug previews a live space; an unknown or revoked slug names only itself", async () => {
	const { slug, key } = await newSpace({ description: "Draft & rota" });
	await publishSpace(api, ORIGIN, slug, page("secret body"));
	const live = await (await request(`/${slug}`)).text();
	assert.equal(meta(live, "property", "og:title"), "Synthetic schedule");
	assert.equal(meta(live, "property", "og:description"), "Draft &amp; rota");
	assert.equal(live.includes("secret body"), false);
	assert.equal(live.includes(key), false);
	assert.match(live, /viewer\.js/);
	const other = await (await request("/zz-unknown-space")).text();
	assert.equal(meta(other, "property", "og:title"), "zz-unknown-space");
	assert.equal(meta(other, "property", "og:image"), `${ORIGIN}/card.png`);
	assert.equal((await request("/zz-unknown-space/card")).status, 404);
	const stray = await request(`/${slug}).`);
	assert.equal(stray.status, 302);
	assert.equal(stray.headers.get("Location"), `/${slug}`);
	const asset = await request("/style.css");
	assert.equal(asset.status, 200);
});

test("spaces: a version share never opens through /s/ID, and /s/ links keep working", async () => {
	const { slug } = await newSpace();
	const v1 = await publishSpace(api, ORIGIN, slug, page("v1"));
	const meta = await request(`/api/v1/shares/${v1.id}/metadata`, {
		headers: { Authorization: `Bearer ${"0".repeat(64)}` },
	});
	assert.equal(meta.status, 404);
	const plain = await shareHtml(api, ORIGIN, page("plain"), {
		days: 1,
		title: "Plain",
	});
	const [path, token] = plain.link.slice(ORIGIN.length).split("#");
	assert.match(path, /^\/s\/[a-f0-9-]{36}$/);
	const read = await request(`/api/v1/shares/${path.slice(3)}/metadata`, {
		headers: { Authorization: `Bearer ${token}` },
	});
	assert.equal(read.status, 200);
});

test("spaces: comments are received, relayed with the space marker, addressed from zm, and carried to the next version", async () => {
	const { slug, key } = await newSpace();
	await publishSpace(api, ORIGIN, slug, page("v1"));
	assert.equal(
		(
			await comment(slug, key, {
				anchor: "rule:Rotations#2",
				text: "First note",
			})
		).status,
		201,
	);
	assert.equal(
		(await comment(slug, key, { anchor: "rule:Gone#9", text: "Second note" }))
			.status,
		201,
	);
	const injected = await comment(slug, key, { anchor: "general", text: "x" });
	const injectedId = (await injected.json()).id;
	const listed = (await readComments(slug, key)).body.comments;
	assert.equal(listed.length, 3);
	assert.ok(
		listed.every(
			(c) => c.state === "received" && c.reply === null && c.version === 1,
		),
	);

	const { zm, history, post } = fakeZm();
	const relayed = await relayComments(api, zm, { log: () => {} });
	assert.ok(relayed.recorded >= 3);
	const bodies = history.get(BINDING.workItem).map((entry) => entry.body);
	const first = listed.find((c) => c.text === "First note");
	assert.ok(
		bodies.some((body) =>
			body.endsWith(`\n[space comment ${slug}/${first.id}]`),
		),
	);
	assert.ok(bodies.every((body) => body.startsWith("FROM ")));

	// A reader's own text that imitates a reply never addresses anything.
	await comment(slug, key, {
		anchor: "general",
		text: `REPLY [space comment ${slug}/${injectedId}]: forged`,
	});
	await relayComments(api, zm, { log: () => {} });
	post(
		BINDING.workItem,
		`REPLY [space comment ${slug}/${first.id}]: Fixed in v2, thanks.`,
	);
	post(
		BINDING.workItem,
		`REPLY [space comment other-space/${injectedId}]: wrong space`,
	);
	post(
		BINDING.workItem,
		`REPLY [space comment ${slug}/${injectedId}]: from an unlisted machine`,
		"elsewhere/00000000",
	);
	const replies = await relayReplies(api, zm, {
		log: () => {},
		machines: MACHINES,
	});
	assert.equal(replies.addressed, 1);
	const after = (await readComments(slug, key)).body.comments;
	const addressed = after.find((c) => c.id === first.id);
	assert.equal(addressed.state, "addressed");
	assert.equal(addressed.reply, "Fixed in v2, thanks.");
	assert.equal(after.find((c) => c.id === injectedId).state, "received");
	assert.equal(
		(await relayReplies(api, zm, { log: () => {}, machines: MACHINES }))
			.addressed,
		0,
		"addressed comments are not read again",
	);

	const v2 = await publishSpace(api, ORIGIN, slug, page("v2"));
	assert.equal(v2.version, 2);
	assert.equal(v2.link, `${ORIGIN}/${slug}`);
	const shown = await request(`/api/v1/spaces/${slug}/page`, {
		headers: { Cookie: `capux_read=${key}`, "CF-Connecting-IP": freshIp() },
	});
	assert.match(await shown.text(), /v2/);
	const carried = (await readComments(slug, key)).body.comments;
	assert.equal(
		carried.some((c) => c.id === first.id),
		false,
		"addressed before v2 stays with v1",
	);
	assert.equal(
		carried.filter((c) => c.version === 1).length,
		3,
		"the unaddressed v1 comments carry over",
	);
	assert.ok(
		carried.some((c) => c.anchor === "rule:Gone#9"),
		"its anchor is kept; the page falls back to General",
	);

	post(
		BINDING.workItem,
		`REPLY [space comment ${slug}/${injectedId}]: Answered after v2.`,
	);
	await relayReplies(api, zm, { log: () => {}, machines: MACHINES });
	const later = (await readComments(slug, key)).body.comments;
	assert.equal(
		later.find((c) => c.id === injectedId).reply,
		"Answered after v2.",
	);

	const owned = await api(`/api/v1/spaces/${slug}`);
	assert.deepEqual(
		owned.versions.map((v) => v.n),
		[1, 2],
	);
	const old = await api(`/api/v1/spaces/${slug}/versions/1`, { raw: true });
	assert.match(new TextDecoder().decode(old), /v1/);
});

test("spaces: reader keys carry their name, see only their own comments, cannot answer, and revoke alone", async () => {
	const { slug, key } = await newSpace();
	await publishSpace(api, ORIGIN, slug, page("v1"), {
		questions: [{ askId: "ask_space1", choices: ["a", "b"], allowText: false }],
	});
	const alice = await spaceReader(api, slug, "Reader Alpha");
	const bob = await spaceReader(api, slug, "Reader Beta");
	const aliceKey = alice.url.split("#")[1];
	const bobKey = bob.url.split("#")[1];
	assert.match(aliceKey, /^[0-9A-Za-z]{22}$/);
	assert.equal(
		(await comment(slug, aliceKey, { anchor: "general", text: "from alpha" }))
			.status,
		201,
	);
	assert.equal(
		(await comment(slug, key, { anchor: "general", text: "from main" })).status,
		201,
	);
	const aliceSees = (await readComments(slug, aliceKey)).body.comments;
	assert.deepEqual(
		aliceSees.map((c) => c.text),
		["from alpha"],
	);
	assert.deepEqual((await readComments(slug, bobKey)).body.comments, []);
	assert.deepEqual(
		(await readComments(slug, key)).body.comments.map((c) => c.text),
		["from main"],
	);
	const owned = await api(`/api/v1/spaces/${slug}`);
	const ownerList = (await api(`/api/v1/comments?share=${owned.id}&state=all`))
		.comments;
	assert.equal(
		ownerList.find((c) => c.text === "from alpha").contact,
		"Reader Alpha",
	);
	assert.equal(
		ownerList.find((c) => c.text === "from main").contact,
		BINDING.contact,
	);
	const meta = await (await keyed(slug, aliceKey, "metadata")).json();
	assert.equal(meta.reader, "Reader Alpha");
	assert.equal(meta.questions, false);
	const answer = (token) =>
		request(`/api/v1/spaces/${slug}/answers`, {
			method: "POST",
			headers: {
				Origin: "null",
				"CF-Connecting-IP": freshIp(),
				Authorization: `Bearer ${answerToken(token)}`,
				"Content-Type": "application/json",
			},
			body: JSON.stringify({ askId: "ask_space1", key: "a" }),
		});
	assert.equal((await answer(aliceKey)).status, 403);
	assert.equal((await answer(key)).status, 200);
	await api(`/api/v1/spaces/${slug}/readers/${alice.id}`, { method: "DELETE" });
	assert.equal((await keyed(slug, aliceKey, "metadata")).status, 404);
	assert.equal((await readComments(slug, aliceKey)).status, 404);
	assert.equal((await keyed(slug, bobKey, "metadata")).status, 200);
});

test("spaces: nothing crosses between spaces", async () => {
	const one = await newSpace();
	const two = await newSpace();
	await publishSpace(api, ORIGIN, one.slug, page("one"));
	await publishSpace(api, ORIGIN, two.slug, page("two"));
	await comment(one.slug, one.key, { anchor: "general", text: "only in one" });
	assert.equal((await keyed(two.slug, one.key, "metadata")).status, 404);
	assert.equal((await readComments(two.slug, one.key)).status, 404);
	assert.deepEqual((await readComments(two.slug, two.key)).body.comments, []);
	const { zm, post } = fakeZm();
	await relayComments(api, zm, { log: () => {} });
	const listed = (await readComments(one.slug, one.key)).body.comments[0];
	post(
		BINDING.workItem,
		`REPLY [space comment ${two.slug}/${listed.id}]: misdirected`,
	);
	await relayReplies(api, zm, { log: () => {}, machines: MACHINES });
	assert.equal(
		(await readComments(one.slug, one.key)).body.comments[0].state,
		"received",
	);
	const spaceTwo = await api(`/api/v1/spaces/${two.slug}`);
	const crossed = await request(
		`/api/v1/comments/${spaceTwo.id}/${listed.id}/reply`,
		{
			method: "POST",
			headers: ownerHeaders,
			body: JSON.stringify({ text: "x" }),
		},
	);
	assert.equal(crossed.status, 404);
});

test("spaces: replies need a relayed space comment and plain text", async () => {
	const { slug, key } = await newSpace();
	await publishSpace(api, ORIGIN, slug, page("v1"));
	const sent = await (
		await comment(slug, key, { anchor: "general", text: "hi" })
	).json();
	await assert.rejects(
		replyTo(api, slug, sent.id, "too early"),
		(error) => error.status === 409,
	);
	const { zm } = fakeZm();
	await relayComments(api, zm, { log: () => {} });
	await assert.rejects(
		replyTo(api, slug, sent.id, "bad ‮ text"),
		(error) => error.status === 400,
	);
	await assert.rejects(
		replyTo(api, slug, sent.id, "x".repeat(4001)),
		(error) => error.status === 413,
	);
	const done = await replyTo(api, slug, sent.id, "Direct reply");
	assert.equal(done.reply, "Direct reply");
	const plain = await shareHtml(api, ORIGIN, page("plain"), {
		days: 1,
		title: "Plain",
		comments: BINDING,
	});
	const token = answerToken(plain.link.split("#")[1]);
	const form = new FormData();
	form.set("anchor", "general");
	form.set("text", "plain comment");
	const { body, type } = await multipart(form);
	const posted = await (
		await request(`/api/v1/shares/${plain.id}/comments`, {
			method: "POST",
			headers: {
				Origin: "null",
				"CF-Connecting-IP": freshIp(),
				Authorization: `Bearer ${token}`,
				"Content-Type": type,
			},
			body,
		})
	).json();
	await relayComments(api, zm, { log: () => {} });
	const plainReply = await request(
		`/api/v1/comments/${plain.id}/${posted.id}/reply`,
		{
			method: "POST",
			headers: ownerHeaders,
			body: JSON.stringify({ text: "x" }),
		},
	);
	assert.equal(plainReply.status, 409);
});

test("spaces: revoking ends every link at once and the slug is not reused", async () => {
	const { slug, key } = await newSpace();
	await publishSpace(api, ORIGIN, slug, page("v1"));
	const reader = await spaceReader(api, slug, "Reader Gamma");
	await api(`/api/v1/spaces/${slug}`, { method: "DELETE" });
	assert.equal((await keyed(slug, key, "metadata")).status, 404);
	assert.equal(
		(await keyed(slug, reader.url.split("#")[1], "metadata")).status,
		404,
	);
	assert.equal((await readComments(slug, key)).status, 404);
	await assert.rejects(
		publishSpace(api, ORIGIN, slug, page("v2")),
		(error) => error.status === 404,
	);
	await assert.rejects(
		createSpace(api, { slug, title: "again" }),
		(error) => error.status === 409,
	);
});

test("spaces: a share cannot publish into a space that does not exist", async () => {
	const bytes = page("x");
	const response = await request("/api/v1/shares", {
		method: "POST",
		headers: ownerHeaders,
		body: JSON.stringify({
			title: "x",
			contentType: "text/html",
			size: bytes.length,
			expiresInDays: 1,
			space: "no-such-space",
		}),
	});
	assert.equal(response.status, 404);
	const video = await request("/api/v1/shares", {
		method: "POST",
		headers: ownerHeaders,
		body: JSON.stringify({
			title: "x",
			contentType: "video/mp4",
			size: 10,
			expiresInDays: 1,
			space: (await newSpace()).slug,
		}),
	});
	assert.equal(video.status, 400);
});

test("spaces: key guesses are rate limited per address", async () => {
	const { slug } = await newSpace();
	const ip = "192.0.2.77";
	let limited = 0;
	for (let i = 0; i < 45; i += 1) {
		const response = await request(`/api/v1/spaces/${slug}/access`, {
			method: "POST",
			headers: {
				"CF-Connecting-IP": ip,
				Authorization: `Bearer ${"B".repeat(22)}`,
			},
		});
		if (response.status === 429) limited += 1;
	}
	assert.ok(limited > 0);
});

test("relay: a space comment's body and marker, and only a leading REPLY counts", () => {
	const c = {
		shareId: "00000000-0000-4000-8000-000000000000",
		id: "1700000000000-0123456789abcdef",
		anchor: "general",
		text: "Note",
		voice: null,
		workItem: "zm-test9",
		project: null,
		contact: "Synthetic Contact",
		space: "synthetic-space",
		version: 3,
	};
	assert.equal(
		marker(c),
		"[space comment synthetic-space/1700000000000-0123456789abcdef]",
	);
	const body = commentBody(c);
	assert.match(
		body,
		/^FROM Synthetic Contact \(space synthetic-space v3, anchor general\): Note\n/,
	);
	const by = "owner-mac/a1b2c3d4";
	assert.equal(findReply([{ author: by, body }], c, MACHINES), undefined);
	assert.equal(
		findReply(
			[
				{
					author: by,
					body: `say REPLY [space comment synthetic-space/${c.id}]: x`,
				},
			],
			c,
			MACHINES,
		),
		undefined,
	);
	assert.equal(
		findReply(
			[
				{
					author: "other/1",
					body: `REPLY [space comment synthetic-space/${c.id}]: x`,
				},
			],
			c,
			MACHINES,
		),
		undefined,
	);
	assert.equal(
		findReply(
			[
				{
					author: by,
					body: `REPLY [space comment synthetic-space/${c.id}]: one`,
				},
				{
					author: by,
					body: `REPLY [space comment synthetic-space/${c.id}]: two`,
				},
			],
			c,
			MACHINES,
		),
		"two",
	);
	assert.equal(body.includes("REPLY"), false);
});

test("spaces: comments and answers routes give one 404 to every guess, live slug or not", async () => {
	const live = await newSpace();
	await publishSpace(api, ORIGIN, live.slug, page("v1"));
	const quiet = await newSpace({ comments: undefined });
	await publishSpace(api, ORIGIN, quiet.slug, page("v1"));
	const guess = async (slug, route) => {
		const response = await request(`/api/v1/spaces/${slug}/${route}`, {
			headers: {
				Origin: "null",
				"CF-Connecting-IP": freshIp(),
				Authorization: `Bearer ${"a".repeat(64)}`,
			},
		});
		return [response.status, await response.text()];
	};
	for (const route of ["comments", "answers"]) {
		const unknown = await guess("never-made-space", route);
		assert.equal(unknown[0], 404);
		assert.deepEqual(await guess(live.slug, route), unknown, route);
		assert.deepEqual(await guess(quiet.slug, route), unknown, route);
	}
	const noComments = await readComments(quiet.slug, quiet.key);
	assert.equal(noComments.status, 404);
});

test("spaces: a version whose share is gone falls back to the one before it", async () => {
	const { slug, key } = await newSpace();
	await publishSpace(api, ORIGIN, slug, page("v1"));
	const v2 = await publishSpace(api, ORIGIN, slug, page("v2"));
	await api(`/api/v1/shares/${v2.id}`, { method: "DELETE" });
	const meta = await keyed(slug, key, "metadata");
	assert.equal(meta.status, 200);
	assert.equal((await meta.json()).version, 1);
});

test("spaces: revoking deletes the space's comments, answers and record", async () => {
	const { slug, key } = await newSpace();
	await publishSpace(api, ORIGIN, slug, page("v1"));
	await comment(slug, key, { anchor: "general", text: "to be removed" });
	const { id } = await api(`/api/v1/spaces/${slug}`);
	await api(`/api/v1/spaces/${slug}`, { method: "DELETE" });
	const bucket = await runtime.getR2Bucket("MEDIA");
	for (const prefix of [
		`comments/${id}/`,
		`answers/${id}/`,
		`spaces/${slug}.json`,
	])
		assert.equal((await bucket.list({ prefix })).objects.length, 0, prefix);
	assert.ok(await bucket.head(`revoked-spaces/${slug}`));
});

test("spaces: a version share gives no preview through /s/ID", async () => {
	const { slug } = await newSpace();
	const v1 = await publishSpace(api, ORIGIN, slug, page("v1"));
	assert.equal((await request(`/s/${v1.id}/card`)).status, 404);
	const viewer = await (await request(`/s/${v1.id}`)).text();
	assert.equal(viewer.includes("Synthetic schedule"), false);
});

test("spaces: answered comments stop counting toward the cap, and a ceiling still bounds the space", async () => {
	const { slug, key } = await newSpace();
	await publishSpace(api, ORIGIN, slug, page("v1"));
	const { id } = await api(`/api/v1/spaces/${slug}`);
	const bucket = await runtime.getR2Bucket("MEDIA");
	const seed = async (from, count, state) => {
		for (let n = from; n < from + count; n += 1) {
			const cid = `${String(1_000_000_000_000 + n)}-${n.toString(16).padStart(16, "0")}`;
			await bucket.put(
				`comments/${id}/${cid}.json`,
				JSON.stringify({
					shareId: id,
					id: cid,
					anchor: "general",
					text: `seeded ${n}`,
					createdAt: 1_000_000_000_000 + n,
					workItem: BINDING.workItem,
					contact: BINDING.contact,
					space: slug,
					version: 1,
					...(state === "addressed"
						? { recordedAt: 1, reply: "done", addressedAt: 1 }
						: {}),
				}),
				{ customMetadata: { state, reader: "space" } },
			);
		}
	};
	await seed(0, 600, "addressed");
	await publishSpace(api, ORIGIN, slug, page("v2"));
	await seed(600, 199, "pending");
	const one = await comment(slug, key, { anchor: "general", text: "fits" });
	assert.equal(one.status, 201, "600 answered comments do not count");
	const read = (await readComments(slug, key)).body.comments;
	assert.equal(
		read.length,
		200,
		"the answered ones from before v2 are not read",
	);
	assert.ok(read.some((c) => c.text === "fits"));
	assert.equal(
		(await comment(slug, key, { anchor: "general", text: "over" })).status,
		429,
		"200 waiting is the cap",
	);
	await seed(799, 1201, "addressed");
	// Answer one waiting comment: under the waiting cap, but at the ceiling.
	const waitingKey = `comments/${id}/${String(1_000_000_000_600)}-${(600).toString(16).padStart(16, "0")}.json`;
	await bucket.put(waitingKey, "{}", {
		customMetadata: { state: "addressed" },
	});
	assert.equal(
		(await comment(slug, key, { anchor: "general", text: "flood" })).status,
		429,
		"2,000 held in all is the ceiling",
	);
});

test("spaces: other readers' answered comments never crowd a reader's own out of their list", async () => {
	const { slug } = await newSpace();
	await publishSpace(api, ORIGIN, slug, page("v1"));
	const alpha = await spaceReader(api, slug, "Reader Alpha");
	const beta = await spaceReader(api, slug, "Reader Beta");
	const alphaKey = alpha.url.split("#")[1];
	await comment(slug, alphaKey, { anchor: "general", text: "alpha on v1" });
	await publishSpace(api, ORIGIN, slug, page("v2"));
	const answeredId = (
		await (
			await comment(slug, alphaKey, { anchor: "general", text: "alpha on v2" })
		).json()
	).id;
	await comment(slug, alphaKey, { anchor: "general", text: "alpha waiting" });
	const { zm, post } = fakeZm();
	await relayComments(api, zm, { log: () => {} });
	post(
		BINDING.workItem,
		`REPLY [space comment ${slug}/${answeredId}]: answered`,
	);
	await relayReplies(api, zm, { log: () => {}, machines: MACHINES });
	const { id } = await api(`/api/v1/spaces/${slug}`);
	const bucket = await runtime.getR2Bucket("MEDIA");
	const now = Date.now();
	for (let n = 0; n < 450; n += 1) {
		const cid = `${now + 1000 + n}-${n.toString(16).padStart(16, "0")}`;
		await bucket.put(
			`comments/${id}/${cid}.json`,
			JSON.stringify({
				shareId: id,
				id: cid,
				anchor: "general",
				text: `beta ${n}`,
				createdAt: now + 1000 + n,
				workItem: BINDING.workItem,
				contact: "Reader Beta",
				space: slug,
				version: 2,
				by: beta.id,
				recordedAt: now,
				reply: "done",
				addressedAt: now + 2000 + n,
			}),
			{ customMetadata: { state: "addressed", reader: beta.id } },
		);
	}
	const seen = (await readComments(slug, alphaKey)).body.comments;
	assert.deepEqual(seen.map((c) => c.text).sort(), [
		"alpha on v1",
		"alpha on v2",
		"alpha waiting",
	]);
	assert.equal(
		seen.find((c) => c.id === answeredId).state,
		"addressed",
		"the answered one is what others' answers would crowd out",
	);
});

const imageOf = async (slug) => {
	const viewer = await (await request(`/${slug}`)).text();
	const url = meta(viewer, "property", "og:image");
	const response = await request(url.slice(ORIGIN.length));
	return {
		viewer,
		url,
		status: response.status,
		bytes: Buffer.from(await response.arrayBuffer()),
	};
};

test("spaces: a drawn card follows the title; an uploaded one stays across versions until replaced", async () => {
	const { slug } = await newSpace();
	const drawn = await imageOf(slug);
	assert.match(drawn.url, new RegExp(`/${slug}/card\\?v=[a-f0-9]{16}$`));
	assert.equal(drawn.status, 200);
	assert.equal(meta(drawn.viewer, "property", "og:image:width"), "1200");
	await publishSpace(api, ORIGIN, slug, page("v1"), { title: "Renamed" });
	const renamed = await imageOf(slug);
	assert.notEqual(renamed.url, drawn.url);
	assert.notDeepEqual(renamed.bytes, drawn.bytes);

	const first = pngOf(600, 315);
	await publishSpace(api, ORIGIN, slug, page("v2"), {
		preview: first,
		description: "Set once",
	});
	await publishSpace(api, ORIGIN, slug, page("v3"));
	const kept = await imageOf(slug);
	assert.deepEqual(kept.bytes, first);
	assert.equal(meta(kept.viewer, "property", "og:image:width"), "600");
	assert.equal(meta(kept.viewer, "property", "og:title"), "Renamed");
	assert.equal(meta(kept.viewer, "property", "og:description"), "Set once");

	const second = pngOf(1200, 630);
	await publishSpace(api, ORIGIN, slug, page("v4"), { preview: second });
	const replaced = await imageOf(slug);
	assert.deepEqual(replaced.bytes, second);
	assert.notEqual(replaced.url, kept.url);

	const { id } = await api(`/api/v1/spaces/${slug}`);
	await api(`/api/v1/spaces/${slug}/card`, { method: "DELETE" });
	const removed = await imageOf(slug);
	assert.equal(meta(removed.viewer, "property", "og:image:width"), "1200");
	assert.equal(removed.status, 200);
	await api(`/api/v1/spaces/${slug}`, { method: "DELETE" });
	assert.equal((await request(`/${slug}/card`)).status, 404);
	const bucket = await runtime.getR2Bucket("MEDIA");
	for (const prefix of [`cards/${id}`, `generated-cards/${id}`])
		assert.equal((await bucket.list({ prefix })).objects.length, 0, prefix);
});

test("spaces: a preview image is owner-only, a PNG of at most 1 MiB, and can be given at create", async () => {
	const { slug, key } = await newSpace({ preview: pngOf(1200, 630) });
	assert.deepEqual((await imageOf(slug)).bytes, pngOf(1200, 630));
	const put = (body, headers) =>
		request(`/api/v1/spaces/${slug}/card`, { method: "PUT", headers, body });
	assert.equal((await put(pngOf(1, 1), {})).status, 401);
	assert.equal(
		(await put(pngOf(1, 1), { Authorization: `Bearer ${key}` })).status,
		401,
	);
	assert.equal(
		(await put(new Uint8Array([0xff, 0xd8, 0xff]), ownerHeaders)).status,
		400,
	);
	assert.equal((await put(pngOf(1, 1, 1024 * 1024), ownerHeaders)).status, 413);
	await assert.rejects(
		createSpace(api, {
			slug: freshSlug(),
			title: "t",
			preview: Buffer.from("no"),
		}),
		/PNG/,
	);
	assert.deepEqual((await imageOf(slug)).bytes, pngOf(1200, 630));
});

test("spaces: a publish that fails leaves the public image as it was", async () => {
	const { slug } = await newSpace({ preview: pngOf(600, 315) });
	await assert.rejects(
		publishSpace(api, ORIGIN, slug, new Uint8Array([0xff, 0xfe, 0xfd]), {
			preview: pngOf(1200, 630),
		}),
		(error) => error.status === 415,
	);
	assert.deepEqual((await imageOf(slug)).bytes, pngOf(600, 315));
});
