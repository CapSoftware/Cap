import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { after, before, test } from "node:test";
import { fileURLToPath } from "node:url";
import { convertV4MiniflareOptions, Miniflare } from "miniflare";
import { createSpace, publishSpace, shareHtml } from "../scripts/questions.mjs";

const owner = "synthetic-owner-token-with-at-least-32-bytes";
const publisher = "synthetic-publish-token-with-at-least-32-bytes";
const unknown = "synthetic-unknown-token-with-at-least-32-bytes";
const ORIGIN = "https://sharing.test";
const encoder = new TextEncoder();
const WORK_ITEM = "zm-pub1";
const PROJECT = "jacks";
const PNG_SIGNATURE = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
const png = () => {
	const bytes = new Uint8Array(33);
	bytes.set(PNG_SIGNATURE);
	const view = new DataView(bytes.buffer);
	view.setUint32(8, 13);
	bytes.set(encoder.encode("IHDR"), 12);
	view.setUint32(16, 1200);
	view.setUint32(20, 630);
	return Buffer.from(bytes);
};
let nextSlug = 1;
const freshSlug = () => `publish-space-${nextSlug++}`;
let nextIp = 1;
const freshIp = () => `203.0.113.${nextIp++}`;
const runtimes = [];

function worker(bindings, ratelimits = {}) {
	const runtime = new Miniflare(
		convertV4MiniflareOptions({
			name: `publish-key-test-${runtimes.length}`,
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
			ratelimits,
			bindings,
		}),
	);
	runtimes.push(runtime);
	return runtime;
}

let runtime;
before(() => {
	runtime = worker(
		{
			UPLOAD_TOKEN: owner,
			PUBLISH_TOKEN: publisher,
			PUBLISH_COMMENTS_WORK_ITEM: WORK_ITEM,
			PUBLISH_COMMENTS_PROJECT: PROJECT,
		},
		{
			PUBLISH_LIMIT: { namespace_id: "6", simple: { limit: 200, period: 60 } },
		},
	);
});
after(async () => {
	for (const each of runtimes) await each.dispose();
});

const call = (path, token, init = {}, on = runtime) =>
	on.dispatchFetch(`${ORIGIN}${path}`, {
		redirect: "manual",
		...init,
		headers: {
			...(token ? { Authorization: `Bearer ${token}` } : {}),
			...(typeof init.body === "string"
				? { "Content-Type": "application/json" }
				: {}),
			...init.headers,
		},
	});

const apiAs =
	(token) =>
	async (path, init = {}) => {
		const response = await call(path, token, init);
		const body = response.status === 204 ? {} : await response.json();
		if (!response.ok) {
			const error = new Error(`${response.status} ${body.error}`);
			error.status = response.status;
			throw error;
		}
		return body;
	};
const ownerApi = apiAs(owner);
const publishApi = apiAs(publisher);

const page = (text) =>
	encoder.encode(`<!doctype html><title>x</title><p>${text}</p>`);

async function publishedBy(token, slug, html) {
	const api = apiAs(token);
	const created = await api("/api/v1/shares", {
		method: "POST",
		body: JSON.stringify({
			title: "Block Studio review",
			contentType: "text/html",
			size: html.length,
			expiresInDays: 30,
			space: slug,
		}),
	});
	const part = await api(`/api/v1/shares/${created.id}/parts/1`, {
		method: "PUT",
		body: html,
	});
	const completed = await api(`/api/v1/shares/${created.id}/complete`, {
		method: "POST",
		body: JSON.stringify({ parts: [{ partNumber: 1, etag: part.etag }] }),
	});
	return { ...completed, id: created.id };
}

async function publishSpaceOf(extra = {}) {
	const slug = freshSlug();
	const created = await publishApi("/api/v1/spaces", {
		method: "POST",
		body: JSON.stringify({ slug, title: "Block Studio", ...extra }),
	});
	return { slug, key: created.url.split("#")[1], created };
}

async function ownerSpaceOf() {
	const slug = freshSlug();
	const created = await createSpace(ownerApi, { slug, title: "Owner space" });
	return { slug, key: created.url.split("#")[1] };
}

// The publish key must get exactly what a key the server never issued gets.
async function sameAsUnknown(path, init = {}, label = path, on = runtime) {
	const send = async (token) => {
		const body =
			init.body instanceof Uint8Array ? Buffer.from(init.body) : init.body;
		const response = await call(path, token, { ...init, body }, on);
		return { status: response.status, text: await response.text() };
	};
	const withPublish = await send(publisher);
	const withUnknown = await send(unknown);
	assert.deepEqual(withPublish, withUnknown, label);
	assert.equal([200, 201, 204].includes(withPublish.status), false, label);
}

test("publish key: creates a space, publishes into it and sets its card", async () => {
	const { slug, key, created } = await publishSpaceOf({
		comments: { contact: "Block Studio reviewer" },
	});
	assert.match(key, /^[0-9A-Za-z]{22}$/);
	assert.equal(created.url, `${ORIGIN}/${slug}#${key}`);
	const v1 = await publishedBy(publisher, slug, page("Version one"));
	assert.equal(v1.version, 1);
	assert.equal(v1.link, `${ORIGIN}/${slug}`);
	const v2 = await publishedBy(publisher, slug, page("Version two"));
	assert.equal(v2.version, 2);
	const card = await call(`/api/v1/spaces/${slug}/card`, publisher, {
		method: "PUT",
		body: png(),
		headers: { "Content-Type": "image/png" },
	});
	assert.equal(card.status, 204);
	const meta = await call(`/api/v1/spaces/${slug}/metadata`, key, {
		headers: { "CF-Connecting-IP": freshIp() },
	});
	assert.equal(meta.status, 200);
	const read = await meta.json();
	assert.equal(read.version, 2);
	assert.equal(read.comments, true);
	const shown = await call(`/api/v1/spaces/${slug}/page`, key, {
		headers: { "CF-Connecting-IP": freshIp() },
	});
	assert.match(await shown.text(), /Version two/);
});

test("publish key: the master owner sees, reads and revokes its spaces", async () => {
	const { slug, key } = await publishSpaceOf({
		comments: { contact: "Block Studio reviewer" },
	});
	await publishedBy(publisher, slug, page("v1"));
	const view = await ownerApi(`/api/v1/spaces/${slug}`);
	assert.equal(view.current, 1);
	assert.equal(view.publishKey, true);
	assert.deepEqual(view.comments, {
		workItem: WORK_ITEM,
		project: PROJECT,
		contact: "Block Studio reviewer",
	});
	const listed = await ownerApi(`/api/v1/comments?share=${view.id}`);
	assert.deepEqual(listed.comments, []);
	const v2 = await publishSpace(ownerApi, ORIGIN, slug, page("owner v2"));
	assert.equal(v2.version, 2);
	await ownerApi(`/api/v1/spaces/${slug}`, { method: "DELETE" });
	const gone = await call(`/api/v1/spaces/${slug}/metadata`, key, {
		headers: { "CF-Connecting-IP": freshIp() },
	});
	assert.equal(gone.status, 404);
});

test("publish key: the comment binding is fixed on the server; the caller gives only the contact", async () => {
	for (const comments of [
		{ workItem: "zm-other", contact: "Someone" },
		{ project: "zm", contact: "Someone" },
		{ contact: "Someone", workItem: WORK_ITEM, project: PROJECT },
		"Someone",
		{ contact: "" },
		{ contact: "two\nlines" },
	]) {
		const response = await call("/api/v1/spaces", publisher, {
			method: "POST",
			body: JSON.stringify({ slug: freshSlug(), title: "t", comments }),
		});
		assert.equal(response.status, 400, JSON.stringify(comments));
	}
	const { slug } = await publishSpaceOf();
	const view = await ownerApi(`/api/v1/spaces/${slug}`);
	assert.equal(view.comments, null);
	const bucket = await runtime.getR2Bucket("MEDIA");
	const record = await (await bucket.get(`spaces/${slug}.json`)).json();
	assert.equal(record.owner, "self-hosted-owner");
	for (const body of [
		{ comments: { workItem: "zm-other", contact: "x" } },
		{
			questions: [{ askId: "01ABCDEFGHJKMNPQRSTVWXYZ00", choices: ["a", "b"] }],
		},
	]) {
		const response = await call("/api/v1/shares", publisher, {
			method: "POST",
			body: JSON.stringify({
				title: "t",
				contentType: "text/html",
				size: 10,
				space: slug,
				...body,
			}),
		});
		assert.equal(response.status, 400, JSON.stringify(body));
	}
});

test("publish key: without configured comment vars, its spaces take no comments", async () => {
	const bare = worker({ UPLOAD_TOKEN: owner, PUBLISH_TOKEN: publisher });
	const refused = await call(
		"/api/v1/spaces",
		publisher,
		{
			method: "POST",
			body: JSON.stringify({
				slug: freshSlug(),
				title: "t",
				comments: { contact: "Someone" },
			}),
		},
		bare,
	);
	assert.equal(refused.status, 400);
	const made = await call(
		"/api/v1/spaces",
		publisher,
		{ method: "POST", body: JSON.stringify({ slug: freshSlug(), title: "t" }) },
		bare,
	);
	assert.equal(made.status, 201);
});

test("publish key: every other owner route answers as an unknown key does", async () => {
	const own = await publishSpaceOf({ comments: { contact: "Reviewer" } });
	const ownVersion = await publishedBy(publisher, own.slug, page("own"));
	const master = await ownerSpaceOf();
	const masterVersion = await publishSpace(
		ownerApi,
		ORIGIN,
		master.slug,
		page("master"),
	);
	const reader = await ownerApi(`/api/v1/spaces/${own.slug}/readers`, {
		method: "POST",
		body: JSON.stringify({ name: "Reader" }),
	});
	const ownView = await ownerApi(`/api/v1/spaces/${own.slug}`);
	const oneOff = await shareHtml(ownerApi, ORIGIN, page("one-off"), {
		days: 1,
		title: "One-off",
	});
	const pending = await ownerApi("/api/v1/shares", {
		method: "POST",
		body: JSON.stringify({
			title: "pending",
			contentType: "text/html",
			size: 10,
			space: master.slug,
		}),
	});
	const pendingOneOff = await ownerApi("/api/v1/shares", {
		method: "POST",
		body: JSON.stringify({ title: "p", contentType: "image/png", size: 10 }),
	});
	const commentId = `${Date.now()}-0123456789abcdef`;
	const json = (value) => JSON.stringify(value);
	const shareBody = (extra) =>
		json({ title: "t", contentType: "text/html", size: 10, ...extra });
	const cases = [
		["/api/v1/comments"],
		[`/api/v1/comments?share=${ownView.id}`],
		[`/api/v1/comments/${ownView.id}/${commentId}`],
		[`/api/v1/comments/${ownView.id}/${commentId}/voice`],
		[
			`/api/v1/comments/${ownView.id}/${commentId}/recorded`,
			{ method: "POST" },
		],
		[
			`/api/v1/comments/${ownView.id}/${commentId}/reply`,
			{ method: "POST", body: json({ text: "hi" }) },
		],
		["/api/v1/answers"],
		[
			`/api/v1/answers/${ownView.id}/01ABCDEFGHJKMNPQRSTVWXYZ00/recorded`,
			{ method: "POST", body: json({ revision: 1 }) },
		],
		[`/api/v1/spaces/${own.slug}`],
		[`/api/v1/spaces/${own.slug}`, { method: "DELETE" }],
		[`/api/v1/spaces/${own.slug}`, { method: "HEAD" }],
		[`/api/v1/spaces/${own.slug}/card`, { method: "GET" }],
		[`/api/v1/spaces/${master.slug}`],
		[`/api/v1/spaces/${master.slug}`, { method: "DELETE" }],
		[
			`/api/v1/spaces/${own.slug}/readers`,
			{ method: "POST", body: json({ name: "Someone" }) },
		],
		[`/api/v1/spaces/${own.slug}/readers/${reader.id}`, { method: "DELETE" }],
		[`/api/v1/spaces/${own.slug}/card`, { method: "DELETE" }],
		[
			`/api/v1/spaces/${master.slug}/card`,
			{ method: "PUT", body: png(), headers: { "Content-Type": "image/png" } },
		],
		[
			"/api/v1/spaces/no-such-space/card",
			{ method: "PUT", body: png(), headers: { "Content-Type": "image/png" } },
		],
		[`/api/v1/spaces/${own.slug}/versions/1`],
		[`/api/v1/spaces/${master.slug}/versions/1`],
		["/api/v1/recovery"],
		[`/api/v1/recovery/${crypto.randomUUID()}`, { method: "DELETE" }],
		["/api/v1/feedback"],
		["/api/v1/feedback/00000000-0000-4000-8000-000000000000"],
		[
			"/api/v1/feedback/00000000-0000-4000-8000-000000000000",
			{ method: "DELETE" },
		],
		["/api/v1/shares", { method: "POST", body: shareBody({}) }],
		[
			"/api/v1/shares",
			{
				method: "POST",
				body: json({ title: "t", contentType: "video/mp4", size: 10 }),
			},
		],
		[
			"/api/v1/shares",
			{ method: "POST", body: shareBody({ space: master.slug }) },
		],
		[
			"/api/v1/shares",
			{ method: "POST", body: shareBody({ space: "no-such-space" }) },
		],
		["/api/v1/shares", { method: "POST", body: shareBody({ space: 7 }) }],
		[`/api/v1/shares/${pending.id}/parts/1`, { method: "PUT", body: "x" }],
		[
			`/api/v1/shares/${pending.id}/complete`,
			{ method: "POST", body: json({ parts: [] }) },
		],
		[
			`/api/v1/shares/${pendingOneOff.id}/parts/1`,
			{ method: "PUT", body: "x" },
		],
		[
			`/api/v1/shares/${pendingOneOff.id}/complete`,
			{ method: "POST", body: json({ parts: [] }) },
		],
		[
			`/api/v1/shares/${crypto.randomUUID()}/parts/1`,
			{ method: "PUT", body: "x" },
		],
		[`/api/v1/shares/${oneOff.id}`, { method: "DELETE" }],
		[`/api/v1/shares/${ownVersion.id}`, { method: "DELETE" }],
		[`/api/v1/shares/${masterVersion.id}`, { method: "DELETE" }],
		[
			`/api/v1/shares/${ownVersion.id}/card`,
			{ method: "PUT", body: png(), headers: { "Content-Type": "image/png" } },
		],
		[`/api/v1/shares/${ownVersion.id}/card`, { method: "DELETE" }],
		[
			`/api/v1/shares/${ownVersion.id}/captions`,
			{ method: "PUT", body: "WEBVTT" },
		],
		[`/api/v1/shares/${ownVersion.id}/captions`, { method: "DELETE" }],
		[`/api/v1/shares/${ownVersion.id}/complete`, { method: "GET" }],
	];
	for (const [path, init = {}] of cases)
		await sameAsUnknown(path, init, `${init.method ?? "GET"} ${path}`);
	assert.equal((await ownerApi(`/api/v1/spaces/${own.slug}`)).current, 1);
	const stillThere = await call(
		`/api/v1/spaces/${own.slug}/metadata`,
		own.key,
		{
			headers: { "CF-Connecting-IP": freshIp() },
		},
	);
	assert.equal(stillThere.status, 200);
	const masterStill = await call(
		`/api/v1/spaces/${master.slug}/metadata`,
		master.key,
		{ headers: { "CF-Connecting-IP": freshIp() } },
	);
	assert.equal(masterStill.status, 200);
	const readerStill = await call(
		`/api/v1/spaces/${own.slug}/metadata`,
		reader.url.split("#")[1],
		{ headers: { "CF-Connecting-IP": freshIp() } },
	);
	assert.equal(readerStill.status, 200);
});

test("publish key: the master key still does everything, including in the key's spaces", async () => {
	const { slug } = await publishSpaceOf({ comments: { contact: "Reviewer" } });
	const card = await call(`/api/v1/spaces/${slug}/card`, owner, {
		method: "PUT",
		body: png(),
		headers: { "Content-Type": "image/png" },
	});
	assert.equal(card.status, 204);
	const ownerSpace = await createSpace(ownerApi, {
		slug: freshSlug(),
		title: "Owner",
		comments: { workItem: "zm-any1", project: "zm", contact: "Anyone" },
	});
	const view = await ownerApi(`/api/v1/spaces/${ownerSpace.slug}`);
	assert.equal(view.publishKey, false);
	assert.equal(view.comments.workItem, "zm-any1");
	const oneOff = await shareHtml(ownerApi, ORIGIN, page("one-off"), {
		days: 1,
		title: "One-off",
	});
	assert.match(oneOff.link, /\/s\/[a-f0-9-]{36}#/);
	const reader = await ownerApi(`/api/v1/spaces/${slug}/readers`, {
		method: "POST",
		body: JSON.stringify({ name: "Reader" }),
	});
	assert.match(reader.url, new RegExp(`/${slug}#`));
});

test("publish key: unset or shorter than 32 characters means off", async () => {
	const off = worker({ UPLOAD_TOKEN: owner });
	const short = "short-publish-token";
	const shortOn = worker({ UPLOAD_TOKEN: owner, PUBLISH_TOKEN: short });
	const create = {
		method: "POST",
		body: JSON.stringify({ slug: freshSlug(), title: "t" }),
	};
	await sameAsUnknown("/api/v1/spaces", create, "unset", off);
	const withShort = await call("/api/v1/spaces", short, create, shortOn);
	const withUnknown = await call("/api/v1/spaces", unknown, create, shortOn);
	assert.equal(withShort.status, 401);
	assert.equal(await withShort.text(), await withUnknown.text());
	const unconfigured = worker({ PUBLISH_TOKEN: publisher });
	await sameAsUnknown("/api/v1/comments", {}, "no master", unconfigured);
	await sameAsUnknown(
		"/api/v1/spaces",
		{ method: "POST", body: JSON.stringify({ slug: freshSlug(), title: "t" }) },
		"no master create",
		unconfigured,
	);
});

test("publish key: creates are rate limited per key", async () => {
	const limited = worker(
		{ UPLOAD_TOKEN: owner, PUBLISH_TOKEN: publisher },
		{ PUBLISH_LIMIT: { namespace_id: "7", simple: { limit: 2, period: 60 } } },
	);
	const slug = freshSlug();
	const create = (token, name = freshSlug()) =>
		call(
			"/api/v1/spaces",
			token,
			{ method: "POST", body: JSON.stringify({ slug: name, title: "t" }) },
			limited,
		);
	assert.equal((await create(publisher, slug)).status, 201);
	assert.equal((await create(publisher)).status, 201);
	assert.equal((await create(publisher)).status, 429);
	assert.equal(
		(await create(owner)).status,
		201,
		"the master key is not limited",
	);
	const share = await call(
		"/api/v1/shares",
		publisher,
		{
			method: "POST",
			body: JSON.stringify({
				title: "t",
				contentType: "text/html",
				size: 10,
				space: slug,
			}),
		},
		limited,
	);
	assert.equal(share.status, 429);
});

test("publish key: neither token is stored", async () => {
	const { slug } = await publishSpaceOf();
	const version = await publishedBy(publisher, slug, page("v1"));
	const bucket = await runtime.getR2Bucket("MEDIA");
	for (const key of [`spaces/${slug}.json`, `shares/${version.id}.json`]) {
		const text = await (await bucket.get(key)).text();
		assert.equal(text.includes(publisher), false);
		assert.equal(text.includes(owner), false);
		assert.equal(
			text.includes(createHash("sha256").update(publisher).digest("hex")),
			false,
		);
	}
});

test("publish key: it cannot publish a video into any space, nor caption or read one", async () => {
	const { slug, key } = await publishSpaceOf({
		comments: { contact: "Block Studio reviewer" },
	});
	await publishedBy(publisher, slug, page("v1"));
	const video = (space) =>
		JSON.stringify({
			title: "Film",
			contentType: "video/mp4",
			size: 10,
			expiresInDays: 1,
			space,
		});
	const own = await call("/api/v1/shares", publisher, {
		method: "POST",
		body: video(slug),
	});
	assert.equal(own.status, 400);
	assert.match((await own.json()).error, /HTML pages only/);
	assert.equal((await ownerApi(`/api/v1/spaces/${slug}`)).current, 1);

	const master = await ownerSpaceOf();
	const bytes = new Uint8Array(10);
	const created = await ownerApi("/api/v1/shares", {
		method: "POST",
		body: video(master.slug),
	});
	const part = await ownerApi(`/api/v1/shares/${created.id}/parts/1`, {
		method: "PUT",
		body: bytes,
	});
	await ownerApi(`/api/v1/shares/${created.id}/complete`, {
		method: "POST",
		body: JSON.stringify({ parts: [{ partNumber: 1, etag: part.etag }] }),
	});
	await sameAsUnknown("/api/v1/shares", {
		method: "POST",
		body: video(master.slug),
	});
	await sameAsUnknown(`/api/v1/shares/${created.id}/captions`, {
		method: "PUT",
		body: "WEBVTT\n",
		headers: { "Content-Type": "text/vtt" },
	});
	await sameAsUnknown(`/api/v1/spaces/${master.slug}/media/1`);
	await sameAsUnknown(`/api/v1/spaces/${master.slug}/captions/1`);
	const reader = await call(
		`/api/v1/spaces/${master.slug}/media/1`,
		master.key,
	);
	assert.equal(reader.status, 200);
	assert.equal(
		(await call(`/api/v1/spaces/${slug}/media/1`, key)).status,
		404,
		"a page version has no film to play",
	);
});
