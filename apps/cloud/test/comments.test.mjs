import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { after, before, test } from "node:test";
import { fileURLToPath } from "node:url";
import { convertV4MiniflareOptions, Miniflare } from "miniflare";
import {
	commentBody,
	marker,
	relayComments,
	validComment,
} from "../scripts/comments-relay.mjs";
import { shareHtml } from "../scripts/questions.mjs";

let runtime;
const owner = "synthetic-owner-token-with-at-least-32-bytes";
const ownerHeaders = { Authorization: `Bearer ${owner}` };
const ORIGIN = "https://sharing.test";
const encoder = new TextEncoder();
const BINDING = {
	workItem: "zm-test1",
	project: "zm",
	contact: "Synthetic Contact",
};
const WEBM = new Uint8Array([0x1a, 0x45, 0xdf, 0xa3, 1, 2, 3, 4, 5, 6]);
let nextIp = 1;
const freshIp = () => `203.0.113.${nextIp++}`;

before(async () => {
	runtime = new Miniflare(
		convertV4MiniflareOptions({
			name: "comments-test",
			modules: true,
			scriptPath: fileURLToPath(new URL("../dist/index.js", import.meta.url)),
			compatibilityDate: "2026-10-25",
			r2Buckets: ["MEDIA"],
			ratelimits: {
				COMMENT_LIMIT: { namespace_id: "4", simple: { limit: 6, period: 60 } },
			},
			bindings: { UPLOAD_TOKEN: owner },
		}),
	);
});
after(async () => runtime?.dispose());

const request = (path, init = {}) =>
	runtime.dispatchFetch(`${ORIGIN}${path}`, init);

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

const answerToken = (readToken) =>
	createHash("sha256").update(`share-answer/1:${readToken}`).digest("hex");

const ownerApi = async (path, init = {}) => {
	const response = await request(path, {
		...init,
		headers: { ...ownerHeaders, ...init.headers },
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

async function share(extra = { comments: BINDING }) {
	const bytes = encoder.encode("<!doctype html><title>x</title><p>Rules</p>");
	const created = await request("/api/v1/shares", {
		method: "POST",
		headers: ownerHeaders,
		body: JSON.stringify({
			title: "Synthetic rules",
			contentType: "text/html",
			size: bytes.length,
			expiresInDays: 1,
			...extra,
		}),
	});
	assert.equal(created.status, 201, await created.clone().text());
	const body = await created.json();
	const part = await request(`/api/v1/shares/${body.id}/parts/1`, {
		method: "PUT",
		headers: ownerHeaders,
		body: bytes,
	});
	const done = await request(`/api/v1/shares/${body.id}/complete`, {
		method: "POST",
		headers: ownerHeaders,
		body: JSON.stringify({ parts: [await part.json()] }),
	});
	assert.equal(done.status, 200);
	const readToken = body.sharePath.split("#")[1];
	const token = answerToken(readToken);
	const path = `/api/v1/shares/${body.id}`;
	const send = async (
		fields,
		{ auth = token, origin = "null", address = freshIp() } = {},
	) => {
		const form = new FormData();
		for (const [name, value] of Object.entries(fields)) form.set(name, value);
		const { body, type } = await multipart(form);
		return request(`${path}/comments`, {
			method: "POST",
			headers: {
				...(origin === "none" ? {} : { Origin: origin }),
				"CF-Connecting-IP": address,
				Authorization: `Bearer ${auth}`,
				"Content-Type": type,
			},
			body,
		});
	};
	const read = ({ auth = token, origin = "null" } = {}) =>
		request(`${path}/comments`, {
			headers: {
				Origin: origin,
				"CF-Connecting-IP": freshIp(),
				Authorization: `Bearer ${auth}`,
			},
		});
	return { id: body.id, path, readToken, token, send, read };
}

const listFor = async (id, state = "pending") =>
	(await ownerApi(`/api/v1/comments?share=${id}&state=${state}`)).comments;

test("comments: only an HTML page takes them, and the binding is validated", async () => {
	const base = { title: "x", size: 10, expiresInDays: 1 };
	const create = (body) =>
		request("/api/v1/shares", {
			method: "POST",
			headers: ownerHeaders,
			body: JSON.stringify({ ...base, ...body }),
		});
	assert.equal(
		(await create({ contentType: "image/png", comments: BINDING })).status,
		400,
	);
	for (const comments of [
		"zm-1",
		{},
		{ ...BINDING, workItem: "../x" },
		{ ...BINDING, workItem: "-flag" },
		{ ...BINDING, project: "Has Space" },
		{ ...BINDING, contact: "" },
		{ ...BINDING, contact: "a\nb" },
		{ ...BINDING, contact: "x".repeat(81) },
		{ workItem: "zm-1" },
	])
		assert.equal(
			(await create({ contentType: "text/html", comments })).status,
			400,
			JSON.stringify(comments),
		);
	assert.equal(
		(
			await create({
				contentType: "text/html",
				comments: { workItem: "bd:zm-1", contact: "Someone" },
			})
		).status,
		201,
	);
});

test("comments: the viewer learns the page takes comments and frames it with the answer token", async () => {
	const page = await share();
	const access = await request(`${page.path}/access`, {
		method: "POST",
		headers: { Authorization: `Bearer ${page.readToken}` },
	});
	const cookie = access.headers.get("Set-Cookie").split(";")[0];
	const meta = await request(`${page.path}/metadata`, {
		headers: { Cookie: cookie },
	});
	const body = await meta.json();
	assert.equal(body.comments, true);
	assert.equal(body.questions, false);
});

test("comments: the recipient sends text and voice, tagged with an anchor; the owner lists, reads and records them", async () => {
	const page = await share();
	const empty = await page.read();
	assert.equal(empty.status, 200);
	assert.equal(empty.headers.get("Access-Control-Allow-Origin"), "null");
	assert.deepEqual(await empty.json(), { comments: [] });

	const text = await page.send({
		anchor: "rule:Rotations#7",
		text: "  Synthetic note\r\nwith​ two lines  ",
	});
	assert.equal(text.status, 201, await text.clone().text());
	assert.equal(text.headers.get("Access-Control-Allow-Origin"), "null");
	const sent = await text.json();
	assert.equal(sent.text, "Synthetic note\nwith two lines");
	assert.equal(sent.voice, false);

	const voice = await page.send({
		anchor: "general",
		voice: new File([WEBM], "memo.webm", { type: "audio/webm;codecs=opus" }),
	});
	assert.equal(voice.status, 201, await voice.clone().text());
	assert.equal((await voice.json()).voice, true);

	const mine = await (await page.read()).json();
	assert.equal(mine.comments.length, 2);
	assert.deepEqual(mine.comments.map((c) => c.anchor).sort(), [
		"general",
		"rule:Rotations#7",
	]);

	const pending = await listFor(page.id);
	assert.equal(pending.length, 2);
	for (const comment of pending) {
		assert.equal(comment.workItem, "zm-test1");
		assert.equal(comment.project, "zm");
		assert.equal(comment.contact, "Synthetic Contact");
		assert.equal(comment.recordedAt, null);
		assert.ok(validComment(comment), JSON.stringify(comment));
	}
	const memo = pending.find((c) => c.voice);
	assert.equal(memo.voice.contentType, "audio/webm");
	assert.equal(
		memo.voice.sha256,
		createHash("sha256").update(WEBM).digest("hex"),
	);
	const one = await ownerApi(`/api/v1/comments/${page.id}/${memo.id}`);
	assert.equal(one.id, memo.id);
	const audio = await request(`/api/v1/comments/${page.id}/${memo.id}/voice`, {
		headers: ownerHeaders,
	});
	assert.equal(audio.status, 200);
	assert.equal(audio.headers.get("Content-Type"), "audio/webm");
	assert.equal(audio.headers.get("X-Content-SHA256"), memo.voice.sha256);
	assert.deepEqual(new Uint8Array(await audio.arrayBuffer()), WEBM);
	const written = pending.find((c) => !c.voice);
	assert.equal(
		(
			await request(`/api/v1/comments/${page.id}/${written.id}/voice`, {
				headers: ownerHeaders,
			})
		).status,
		404,
	);

	const marked = await ownerApi(
		`/api/v1/comments/${page.id}/${memo.id}/recorded`,
		{ method: "POST" },
	);
	assert.ok(marked.recordedAt > 0);
	const again = await ownerApi(
		`/api/v1/comments/${page.id}/${memo.id}/recorded`,
		{ method: "POST" },
	);
	assert.equal(again.recordedAt, marked.recordedAt);
	assert.equal((await listFor(page.id)).length, 1);
	assert.equal((await listFor(page.id, "recorded")).length, 1);
	assert.equal((await listFor(page.id, "all")).length, 2);
	assert.equal((await page.read().then((r) => r.json())).comments.length, 2);
});

test("comments: origin, token, share and content checks", async () => {
	const page = await share();
	assert.equal(
		(
			await page.send(
				{ anchor: "general", text: "x" },
				{ origin: "https://evil.test" },
			)
		).status,
		403,
	);
	assert.equal(
		(await page.send({ anchor: "general", text: "x" }, { origin: "none" }))
			.status,
		403,
	);
	assert.equal(
		(
			await page.send(
				{ anchor: "general", text: "x" },
				{ auth: page.readToken },
			)
		).status,
		401,
	);
	assert.equal(
		(await page.send({ anchor: "general", text: "x" }, { origin: ORIGIN }))
			.status,
		201,
	);
	const preflight = await request(`${page.path}/comments`, {
		method: "OPTIONS",
		headers: { Origin: "null" },
	});
	assert.equal(preflight.status, 204);
	assert.equal(preflight.headers.get("Access-Control-Allow-Origin"), "null");
	assert.equal(preflight.headers.get("Access-Control-Allow-Credentials"), null);
	for (const [fields, status] of [
		[{ text: "no anchor" }, 400],
		[{ anchor: "", text: "x" }, 400],
		[{ anchor: "-x", text: "x" }, 400],
		[{ anchor: "a<b>", text: "x" }, 400],
		[{ anchor: "x".repeat(81), text: "x" }, 400],
		[{ anchor: "general" }, 400],
		[{ anchor: "general", text: "   " }, 400],
		[{ anchor: "general", text: "a‮b" }, 400],
		[{ anchor: "general", text: "a\u0007b" }, 400],
		[{ anchor: "general", text: "x".repeat(4001) }, 413],
		[{ anchor: "general", voice: "not a file" }, 400],
		[
			{
				anchor: "general",
				voice: new File([], "m.webm", { type: "audio/webm" }),
			},
			400,
		],
		[
			{
				anchor: "general",
				voice: new File([new Uint8Array([1, 2, 3, 4])], "m.webm", {
					type: "audio/webm",
				}),
			},
			415,
		],
		[
			{
				anchor: "general",
				voice: new File([WEBM], "m.wav", { type: "audio/wav" }),
			},
			415,
		],
		[
			{
				anchor: "general",
				voice: new File([WEBM, new Uint8Array(3 * 1024 * 1024)], "m.webm", {
					type: "audio/webm",
				}),
			},
			413,
		],
	])
		assert.equal(
			(await page.send(fields)).status,
			status,
			JSON.stringify(Object.keys(fields)),
		);
	const json = await request(`${page.path}/comments`, {
		method: "POST",
		headers: {
			Origin: "null",
			"CF-Connecting-IP": freshIp(),
			Authorization: `Bearer ${page.token}`,
			"Content-Type": "application/json",
		},
		body: JSON.stringify({ anchor: "general", text: "x" }),
	});
	assert.equal(json.status, 415);

	const plain = await share({});
	assert.equal(
		(await plain.send({ anchor: "general", text: "x" })).status,
		404,
	);
	const questionsOnly = await share({
		questions: [{ askId: "ASKSYNTH1", choices: ["a", "b"] }],
	});
	assert.equal(
		(await questionsOnly.send({ anchor: "general", text: "x" })).status,
		404,
	);
	const answers = await request(`${page.path}/answers`, {
		headers: {
			Origin: "null",
			"CF-Connecting-IP": freshIp(),
			Authorization: `Bearer ${page.token}`,
		},
	});
	assert.equal(answers.status, 404);
});

test("comments: rate limited per share and address", async () => {
	const page = await share();
	const address = freshIp();
	const statuses = [];
	for (let i = 0; i < 8; i += 1)
		statuses.push(
			(await page.send({ anchor: "general", text: `n${i}` }, { address }))
				.status,
		);
	assert.ok(statuses.includes(429), statuses.join(","));
	assert.equal(
		(await page.send({ anchor: "general", text: "other" })).status,
		201,
	);
});

test("comments: reading back does not use up the sending limit", async () => {
	const page = await share();
	const address = freshIp();
	for (let i = 0; i < 8; i += 1)
		await request(`${page.path}/comments`, {
			headers: {
				Origin: "null",
				"CF-Connecting-IP": address,
				Authorization: `Bearer ${page.token}`,
			},
		});
	assert.equal(
		(await page.send({ anchor: "general", text: "x" }, { address })).status,
		201,
	);
});

test("comments: the owner list pages past 40 and skips recorded ones; the relay follows every page", async () => {
	const page = await share({ comments: { ...BINDING, workItem: "zm-test4" } });
	for (let i = 0; i < 45; i += 1)
		assert.equal(
			(await page.send({ anchor: "general", text: `n${i}` })).status,
			201,
		);
	const all = (await ownerApi(`/api/v1/comments?share=${page.id}&state=all`))
		.comments;
	for (const comment of [all[0], all[10], all[39]])
		await ownerApi(`/api/v1/comments/${page.id}/${comment.id}/recorded`, {
			method: "POST",
		});
	const first = await ownerApi(`/api/v1/comments?share=${page.id}`);
	assert.equal(first.comments.length, 40);
	assert.equal(first.more, true);
	assert.match(first.next, /^comments\//);
	const second = await ownerApi(
		`/api/v1/comments?share=${page.id}&after=${encodeURIComponent(first.next)}`,
	);
	assert.equal(second.comments.length, 2);
	assert.equal(second.more, false);
	assert.equal(second.next, null);
	const ids = new Set([...first.comments, ...second.comments].map((c) => c.id));
	assert.equal(ids.size, 42);
	for (const comment of [all[0], all[10], all[39]])
		assert.equal(ids.has(comment.id), false);
	const { zm, history } = fakeZm();
	const summary = await relayComments(ownerApi, zm, {
		share: page.id,
		log: () => {},
	});
	assert.deepEqual(summary, { recorded: 42, failed: 0, more: false });
	assert.equal(history.get("zm-test4").length, 42);
	assert.equal((await listFor(page.id)).length, 0);
});

test("comments: revoking ends commenting; the owner still reads and records what was sent", async () => {
	const page = await share();
	assert.equal(
		(await page.send({ anchor: "general", text: "before" })).status,
		201,
	);
	await ownerApi(page.path, { method: "DELETE" });
	assert.equal(
		(await page.send({ anchor: "general", text: "after" })).status,
		404,
	);
	const pending = await listFor(page.id);
	assert.equal(pending.length, 1);
	await ownerApi(`/api/v1/comments/${page.id}/${pending[0].id}/recorded`, {
		method: "POST",
	});
});

test("comments: owner routes need the owner credential and refuse malformed paths", async () => {
	assert.equal((await request("/api/v1/comments")).status, 401);
	for (const path of [
		"/api/v1/comments?state=nope",
		"/api/v1/comments?share=../x",
		"/api/v1/comments?after=answers/x",
	])
		assert.equal(
			(await request(path, { headers: ownerHeaders })).status,
			400,
			path,
		);
	const id = "00000000-0000-0000-0000-000000000000";
	assert.equal(
		(
			await request(`/api/v1/comments/${id}/1700000000000-0000000000000000`, {
				headers: ownerHeaders,
			})
		).status,
		404,
	);
	assert.equal(
		(
			await request(`/api/v1/comments/${id}/nope/recorded`, {
				method: "POST",
				headers: ownerHeaders,
			})
		).status,
		404,
	);
	assert.equal(
		(
			await request("/api/v1/comments", {
				method: "POST",
				headers: ownerHeaders,
			})
		).status,
		405,
	);
});

test("comments: a share takes at most 200", async () => {
	const page = await share();
	let last;
	for (let i = 0; i < 201; i += 1)
		last = await page.send({ anchor: "general", text: `n${i}` });
	assert.equal(last.status, 429);
	assert.equal((await listFor(page.id, "all")).length, 40);
});

function fakeZm() {
	const history = new Map();
	const calls = [];
	const zm = (args) => {
		calls.push(args);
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
	return { zm, calls, history };
}

test("relay: posts each comment to its work item as the contact's, transcribing voice, and is safe to run twice", async () => {
	const page = await share();
	await page.send({ anchor: "rule:Rotations#7", text: "Synthetic rule note" });
	await page.send({
		anchor: "general",
		text: "See memo",
		voice: new File([WEBM], "memo.webm", { type: "audio/webm" }),
	});
	const { zm, calls, history } = fakeZm();
	const heard = [];
	const transcribe = async (bytes, type) => {
		heard.push([bytes.length, type]);
		return { text: "Synthetic spoken words.", seconds: 42.4 };
	};
	const logs = [];
	const dry = await relayComments(ownerApi, zm, {
		share: page.id,
		dryRun: true,
		transcribe,
		log: (line) => logs.push(line),
	});
	assert.equal(dry.recorded, 0);
	assert.equal(history.size, 0);
	assert.equal(heard.length, 0);
	assert.ok(logs.some((line) => line.startsWith("WOULD RUN zm ")));

	const first = await relayComments(ownerApi, zm, {
		share: page.id,
		transcribe,
		log: () => {},
	});
	assert.deepEqual(first, { recorded: 2, failed: 0, more: false });
	assert.deepEqual(heard, [[WEBM.length, "audio/webm"]]);
	const posted = history.get("zm-test1");
	assert.equal(posted.length, 2);
	const rule = posted.find((c) => c.body.includes("rule:Rotations#7"));
	assert.match(
		rule.body,
		/^FROM Synthetic Contact \(page comment, anchor rule:Rotations#7\): Synthetic rule note\n\[page comment [a-f0-9-]{36}\/\d{13}-[a-f0-9]{16}\]$/,
	);
	const spoken = posted.find((c) => c.body.includes("anchor general"));
	assert.match(
		spoken.body,
		/\nVoice memo, 0:42 \(Whisper transcript\): Synthetic spoken words\.\n/,
	);
	const post = calls.find((args) => args[1] === "comment");
	assert.deepEqual(post.slice(0, 5), [
		"work",
		"comment",
		"--project",
		"zm",
		"--",
	]);
	assert.equal(post[5], "zm-test1");

	const second = await relayComments(ownerApi, zm, {
		share: page.id,
		transcribe,
		log: () => {},
	});
	assert.deepEqual(second, { recorded: 0, failed: 0, more: false });
	assert.equal(history.get("zm-test1").length, 2);
	assert.equal((await listFor(page.id, "recorded")).length, 2);
});

test("relay: a comment zm already holds is only marked; a spoofed marker in text does not count", async () => {
	const page = await share({
		comments: { ...BINDING, workItem: "zm-test2" },
	});
	await page.send({ anchor: "general", text: "First" });
	const [comment] = await listFor(page.id);
	const { zm, history } = fakeZm();
	history.set("zm-test2", [
		{ body: `FROM someone: [page comment ${page.id}/${comment.id}] spoof` },
	]);
	await relayComments(ownerApi, zm, { share: page.id, log: () => {} });
	assert.equal(history.get("zm-test2").length, 2);

	await page.send({ anchor: "general", text: "Second" });
	const [second] = await listFor(page.id);
	history.get("zm-test2").push({ body: commentBody(second) });
	const summary = await relayComments(ownerApi, zm, {
		share: page.id,
		log: () => {},
	});
	assert.deepEqual(summary, { recorded: 1, failed: 0, more: false });
	assert.equal(history.get("zm-test2").length, 3);
});

test("relay: failures leave comments pending", async () => {
	const page = await share({
		comments: { ...BINDING, workItem: "zm-test3" },
	});
	await page.send({
		anchor: "general",
		voice: new File([WEBM], "memo.webm", { type: "audio/webm" }),
	});
	const { zm, history } = fakeZm();
	const failing = await relayComments(ownerApi, zm, {
		share: page.id,
		transcribe: async () => {
			throw new Error("no key");
		},
		log: () => {},
	});
	assert.deepEqual(failing, { recorded: 0, failed: 1, more: false });
	assert.equal(history.size, 0);
	const broken = await relayComments(
		ownerApi,
		() => ({ ok: false, output: "down" }),
		{ share: page.id, transcribe: async () => ({ text: "x" }), log: () => {} },
	);
	assert.equal(broken.failed, 1);
	assert.equal((await listFor(page.id)).length, 1);
});

test("relay: malformed server data is refused", () => {
	const good = {
		shareId: "00000000-0000-0000-0000-000000000000",
		id: "1700000000000-0000000000000000",
		anchor: "general",
		text: "x",
		voice: null,
		workItem: "zm-1",
		project: null,
		contact: "Someone",
	};
	assert.ok(validComment(good));
	for (const bad of [
		{ ...good, workItem: "--flag" },
		{ ...good, project: "--x" },
		{ ...good, contact: "a\nb" },
		{ ...good, anchor: "a\nb" },
		{ ...good, id: "../x" },
		{ ...good, text: null },
		{ ...good, voice: { contentType: "text/html", size: 1, sha256: "0" } },
	])
		assert.equal(validComment(bad), false, JSON.stringify(bad));
	assert.equal(marker(good), `[page comment ${good.shareId}/${good.id}]`);
	assert.equal(
		commentBody({ ...good, text: "one\nFROM fake (page comment): two" }),
		`FROM Someone (page comment, anchor general): one\n  FROM fake (page comment): two\n${marker(good)}`,
	);
	assert.equal(
		commentBody({ ...good, text: null }, { text: "", seconds: 150 }),
		`FROM Someone (page comment, anchor general): (voice memo only)\nVoice memo, 2:00, first 2 minutes (Whisper transcript): (no speech heard)\n${marker(good)}`,
	);
});

test("share-page: shares a built page with question and comment bindings", async () => {
	const html = encoder.encode("<!doctype html><title>x</title><p>Built</p>");
	const shared = await shareHtml(ownerApi, ORIGIN, html, {
		title: "Synthetic schedule",
		description: "A test page.",
		questions: [{ askId: "ASKSYNTH2", choices: ["a", "b"], allowText: true }],
		comments: BINDING,
	});
	assert.match(shared.link, /\/s\/[a-f0-9-]{36}#[a-f0-9]{64}$/);
	const token = answerToken(shared.link.split("#")[1]);
	const form = new FormData();
	form.set("anchor", "general");
	form.set("text", "hello");
	const encoded = await multipart(form);
	const sent = await request(`/api/v1/shares/${shared.id}/comments`, {
		method: "POST",
		headers: {
			Origin: "null",
			"CF-Connecting-IP": freshIp(),
			Authorization: `Bearer ${token}`,
			"Content-Type": encoded.type,
		},
		body: encoded.body,
	});
	assert.equal(sent.status, 201);
	const answer = await request(`/api/v1/shares/${shared.id}/answers`, {
		method: "POST",
		headers: {
			Origin: "null",
			"CF-Connecting-IP": freshIp(),
			Authorization: `Bearer ${token}`,
			"Content-Type": "application/json",
		},
		body: JSON.stringify({ askId: "ASKSYNTH2", key: "a" }),
	});
	assert.equal(answer.status, 200);
});
