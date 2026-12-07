import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, test } from "node:test";
import { fileURLToPath } from "node:url";
import { convertV4MiniflareOptions, Miniflare } from "miniflare";
import {
	anchorWords,
	noticeArgs,
	noticeText,
	pageLabels,
	parseNotify,
	relayComments,
} from "../scripts/notes-relay.mjs";
import { notifyOption, options, takeLock } from "../scripts/questions.mjs";

const owner = "synthetic-owner-token-with-at-least-32-bytes";
const publisher = "synthetic-publish-token-with-at-least-32-bytes";
const ORIGIN = "https://sharing.test";
const encoder = new TextEncoder();
const WORK_ITEM = "zm-studio1";
const PROJECT = "jacks";
const PEOPLE = ["human:first-owner", "human:second-owner"];
const NOTIFY = { workItem: WORK_ITEM, to: PEOPLE };
const PROGRAM = "Synthetic Surgery Program";
const TITLE = `${PROGRAM} 2026-27 block schedule`;
const WEBM = new Uint8Array([0x1a, 0x45, 0xdf, 0xa3, 1, 2, 3, 4, 5, 6]);
let runtime;
let nextSlug = 1;
const freshSlug = () => `synthetic-surgery-${nextSlug++}`;
let nextIp = 1;
const freshIp = () => `203.0.113.${nextIp++}`;

before(() => {
	runtime = new Miniflare(
		convertV4MiniflareOptions({
			name: "relay-notify-test",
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
			bindings: {
				UPLOAD_TOKEN: owner,
				PUBLISH_TOKEN: publisher,
				PUBLISH_COMMENTS_WORK_ITEM: WORK_ITEM,
				PUBLISH_COMMENTS_PROJECT: PROJECT,
			},
		}),
	);
});
after(async () => runtime?.dispose());

const call = (path, token, init = {}) =>
	runtime.dispatchFetch(`${ORIGIN}${path}`, {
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
		if (init.raw && response.ok) return response.arrayBuffer();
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

const answerToken = (key) =>
	createHash("sha256").update(`share-answer/1:${key}`).digest("hex");

const pageWith = (labels) =>
	encoder.encode(
		`<!doctype html><title>x</title><p>Rules</p>${
			labels
				? `<script type="application/json" id="comment-anchors">${JSON.stringify(labels)}</script>`
				: ""
		}`,
	);

async function studioSpace(labels) {
	const slug = freshSlug();
	const created = await publishApi("/api/v1/spaces", {
		method: "POST",
		body: JSON.stringify({
			slug,
			title: TITLE,
			comments: { contact: PROGRAM },
		}),
	});
	const html = pageWith(labels);
	const share = await publishApi("/api/v1/shares", {
		method: "POST",
		body: JSON.stringify({
			title: TITLE,
			contentType: "text/html",
			size: html.length,
			expiresInDays: 30,
			space: slug,
		}),
	});
	const part = await publishApi(`/api/v1/shares/${share.id}/parts/1`, {
		method: "PUT",
		body: html,
	});
	await publishApi(`/api/v1/shares/${share.id}/complete`, {
		method: "POST",
		body: JSON.stringify({ parts: [{ partNumber: 1, etag: part.etag }] }),
	});
	return { slug, id: created.id, key: created.url.split("#")[1] };
}

async function comment(space, fields) {
	const form = new FormData();
	for (const [name, value] of Object.entries(fields)) form.set(name, value);
	const encoded = new Request("https://encode.test/", {
		method: "POST",
		body: form,
	});
	const response = await call(
		`/api/v1/spaces/${space.slug}/comments`,
		answerToken(space.key),
		{
			method: "POST",
			headers: {
				Origin: "null",
				"CF-Connecting-IP": freshIp(),
				"Content-Type": encoded.headers.get("Content-Type"),
			},
			body: Buffer.from(await encoded.arrayBuffer()),
		},
	);
	assert.equal(response.status, 201, await response.clone().text());
	return response.json();
}

const pending = async (space) =>
	(await ownerApi(`/api/v1/comments?share=${space.id}&state=pending`)).comments;

// Like zm: a work item keeps its comments, and mail under a request id that
// was already used is refused.
function fakeZm({ refuse = () => false } = {}) {
	const history = new Map();
	const mail = [];
	const used = new Set();
	const zm = (args) => {
		const split = args.indexOf("--");
		const [to, body] = args.slice(split + 1);
		if (args[0] === "work" && args[1] === "comments")
			return { ok: true, output: JSON.stringify(history.get(to) ?? []) };
		if (args[0] === "work" && args[1] === "comment") {
			history.set(to, [...(history.get(to) ?? []), { body }]);
			return { ok: true, output: "{}" };
		}
		if (args[0] === "send") {
			const id = args[args.indexOf("--client-request-id") + 1];
			if (refuse(to)) return { ok: false, output: "zm: mail is down" };
			if (used.has(id))
				return { ok: false, output: "client_request_id already used" };
			used.add(id);
			mail.push({ to, body, args: args.slice(0, split) });
			return { ok: true, output: "{}" };
		}
		return { ok: false, output: "unknown" };
	};
	return { zm, history, mail };
}

test("notify: a publish-key space's comment is relayed by the owner to the work item the server fixed", async () => {
	const space = await studioSpace();
	await comment(space, { anchor: "general", text: "Synthetic first note" });
	const { zm, history, mail } = fakeZm();
	const summary = await relayComments(ownerApi, zm, {
		share: space.id,
		log: () => {},
	});
	assert.deepEqual(summary, { recorded: 1, failed: 0, more: false });
	const [posted] = history.get(WORK_ITEM);
	assert.match(
		posted.body,
		new RegExp(
			`^FROM ${PROGRAM} \\(space ${space.slug} v1, anchor general\\): Synthetic first note\\n`,
		),
	);
	assert.equal(mail.length, 0, "nobody is told unless the relay is asked to");
});

test("notify: each new comment is told once to every person named, in plain words", async () => {
	const space = await studioSpace({
		"rule:Block rotations#3": "Rule: Nobody works more than two night blocks",
	});
	const sent = await comment(space, {
		anchor: "rule:Block rotations#3",
		text: "Synthetic: this should be three.\nSecond line.",
	});
	await comment(space, { anchor: "rule:Call#7", text: "Synthetic call note" });
	const { zm, history, mail } = fakeZm();
	const first = await relayComments(ownerApi, zm, {
		share: space.id,
		notify: NOTIFY,
		log: () => {},
	});
	assert.deepEqual(first, { recorded: 2, failed: 0, more: false });
	assert.equal(history.get(WORK_ITEM).length, 2);
	assert.equal(mail.length, 4);
	for (const person of PEOPLE) {
		const mine = mail.filter((each) => each.to === person);
		assert.equal(mine.length, 2, person);
		const labelled = mine.find((each) => each.body.includes("three"));
		assert.equal(
			labelled.body,
			[
				`Someone left a comment on the review page "${TITLE}".`,
				"",
				`From: ${PROGRAM}`,
				"About: Rule: Nobody works more than two night blocks",
				"They wrote: Synthetic: this should be three.",
				"  Second line.",
			].join("\n"),
		);
		const plain = mine.find((each) => each.body.includes("call note"));
		assert.match(plain.body, /\nAbout: Rule 7 in Call\n/);
		for (const each of mine) {
			assert.deepEqual(each.args.slice(0, 5), [
				"send",
				"--project",
				PROJECT,
				"--kind",
				"report",
			]);
			for (const hidden of [space.slug, space.id, sent.id, WORK_ITEM])
				assert.equal(each.body.includes(hidden), false, hidden);
		}
	}

	const second = await relayComments(ownerApi, zm, {
		share: space.id,
		notify: NOTIFY,
		log: () => {},
	});
	assert.deepEqual(second, { recorded: 0, failed: 0, more: false });
	assert.equal(mail.length, 4);
	assert.equal(history.get(WORK_ITEM).length, 2);
});

test("notify: a person who could not be told keeps the comment waiting, and the next run tells only them", async () => {
	const space = await studioSpace();
	await comment(space, { anchor: "general", text: "Synthetic retry note" });
	let down = true;
	const { zm, history, mail } = fakeZm({
		refuse: (to) => down && to === PEOPLE[1],
	});
	const logs = [];
	const failed = await relayComments(ownerApi, zm, {
		share: space.id,
		notify: NOTIFY,
		log: (line) => logs.push(line),
	});
	assert.deepEqual(failed, { recorded: 0, failed: 1, more: false });
	assert.ok(logs.some((line) => line.startsWith("FAILED ")));
	assert.equal((await pending(space)).length, 1);
	assert.deepEqual(
		mail.map((each) => each.to),
		[PEOPLE[0]],
	);

	down = false;
	const retried = await relayComments(ownerApi, zm, {
		share: space.id,
		notify: NOTIFY,
		log: () => {},
	});
	assert.deepEqual(retried, { recorded: 1, failed: 0, more: false });
	assert.deepEqual(
		mail.map((each) => each.to),
		PEOPLE,
	);
	assert.equal(history.get(WORK_ITEM).length, 1);
	assert.equal((await pending(space)).length, 0);
});

test("notify: only the named work item's comments are told, and a dry run sends nothing", async () => {
	const space = await studioSpace();
	await comment(space, { anchor: "general", text: "Synthetic dry note" });
	const { zm, history, mail } = fakeZm();
	const logs = [];
	const dry = await relayComments(ownerApi, zm, {
		share: space.id,
		notify: NOTIFY,
		dryRun: true,
		log: (line) => logs.push(line),
	});
	assert.deepEqual(dry, { recorded: 0, failed: 0, more: false });
	assert.equal(history.size, 0);
	assert.equal(mail.length, 0);
	assert.equal(
		logs.filter((line) => line.startsWith('WOULD RUN zm "send"')).length,
		2,
	);
	assert.equal((await pending(space)).length, 1);

	const other = await relayComments(ownerApi, zm, {
		share: space.id,
		notify: { workItem: "zm-other9", to: PEOPLE },
		log: () => {},
	});
	assert.deepEqual(other, { recorded: 1, failed: 0, more: false });
	assert.equal(mail.length, 0);
});

test("notify: a voice memo's transcript is told too, also when zm already held the comment", async () => {
	const space = await studioSpace();
	await comment(space, {
		anchor: "general",
		voice: new File([WEBM], "memo.webm", { type: "audio/webm" }),
	});
	let down = true;
	const { zm, mail } = fakeZm({ refuse: () => down });
	let heard = 0;
	const transcribe = async () => {
		heard += 1;
		return { text: "Synthetic spoken words.", seconds: 42.4 };
	};
	const failed = await relayComments(ownerApi, zm, {
		share: space.id,
		notify: NOTIFY,
		transcribe,
		log: () => {},
	});
	assert.equal(failed.failed, 1);
	down = false;
	const retried = await relayComments(ownerApi, zm, {
		share: space.id,
		notify: NOTIFY,
		transcribe,
		log: () => {},
	});
	assert.deepEqual(retried, { recorded: 1, failed: 0, more: false });
	assert.equal(heard, 2);
	assert.equal(mail.length, 2);
	for (const each of mail)
		assert.match(
			each.body,
			/\nThey wrote: \(voice memo only\)\nVoice memo, 0:42 \(Whisper transcript\): Synthetic spoken words\.$/,
		);
});

test("notify: the page's own labels name the anchor; without one the anchor is put in words", () => {
	assert.equal(anchorWords("general"), "General");
	assert.equal(anchorWords("rule:Rotations#7"), "Rule 7 in Rotations");
	assert.equal(
		anchorWords("rule:Block rotations#12"),
		"Rule 12 in Block rotations",
	);
	assert.equal(anchorWords("decision:01ABC"), "Decision: 01ABC");
	assert.equal(anchorWords("call-rules"), "Call rules");
	assert.deepEqual(pageLabels("<p>none</p>"), {});
	assert.deepEqual(
		pageLabels(
			'<script type="application/json" id="comment-anchors">not json</script>',
		),
		{},
	);
	assert.deepEqual(
		pageLabels(
			'<script type="application/json" id="comment-anchors">["a"]</script>',
		),
		{},
	);
	const comment = {
		anchor: "rule:Call#2",
		text: "x",
		contact: "Someone",
		space: "a-space",
	};
	assert.match(
		noticeText(comment, { label: "  Rule:\u0000 one\nline  " }),
		/\nAbout: Rule: one line\n/,
	);
	assert.match(
		noticeText(comment, { label: "y".repeat(400) }),
		/\nAbout: y{299}…\n/,
	);
	assert.match(noticeText(comment, {}), /\nAbout: Rule 2 in Call\n/);
	assert.match(
		noticeText({ ...comment, space: null }, {}),
		/^Someone left a comment on a shared page\.\n/,
	);
	assert.match(
		noticeText(comment, {}),
		/^Someone left a comment on a review page\.\n/,
	);
});

test("notify: only people can be named, and the mail carries a request id zm will not reuse", () => {
	assert.deepEqual(parseNotify("zm-abc1", "human:a, human:b"), {
		workItem: "zm-abc1",
		to: ["human:a", "human:b"],
	});
	for (const [item, to] of [
		["--flag", "human:a"],
		["zm-abc1", "machine:mac"],
		["zm-abc1", "human:a,--kind"],
		["zm-abc1", "human:a,human:a"],
		["zm-abc1", " , "],
		["zm-abc1", Array.from({ length: 9 }, (_, n) => `human:p${n}`).join(",")],
	])
		assert.throws(() => parseNotify(item, to), /notify/, `${item} ${to}`);
	const { named } = options([
		"--notify-item",
		"zm-abc1",
		"--notify",
		"human:a",
	]);
	assert.deepEqual(notifyOption(named), {
		workItem: "zm-abc1",
		to: ["human:a"],
	});
	assert.equal(notifyOption({}), undefined);
	assert.throws(() => notifyOption({ notify: "human:a" }), /go together/);
	assert.throws(() => notifyOption({ "notify-item": "zm-1" }), /go together/);
	const args = noticeArgs(
		{ mailbox: "human:a", project: "zm" },
		"[space comment s/1]",
		"-body",
	);
	assert.deepEqual(args.slice(0, 6), [
		"send",
		"--project",
		"zm",
		"--kind",
		"report",
		"--client-request-id",
	]);
	assert.match(args[6], /^relay-[a-f0-9]{32}$/);
	assert.deepEqual(args.slice(7), ["--", "human:a", "-body"]);
	assert.notEqual(
		args[6],
		noticeArgs(
			{ mailbox: "human:b", project: "zm" },
			"[space comment s/1]",
			"",
		)[6],
	);
});

test("relay lock: one relay at a time, and a lock left by a dead run is taken over", () => {
	const dir = mkdtempSync(join(tmpdir(), "relay-lock-test-"));
	try {
		const path = join(dir, "made-on-demand", "relay.lock");
		const release = takeLock(path);
		assert.equal(typeof release, "function");
		assert.equal(readFileSync(path, "utf8").trim(), `${process.pid}`);
		assert.equal(takeLock(path), undefined);
		assert.equal(
			typeof takeLock(path, { now: () => Date.now() + 61 * 60 * 1000 }),
			"function",
			"a lock over an hour old is stale even if its process id is in use",
		);
		assert.equal(takeLock(path), undefined);
		release();
		writeFileSync(path, "not a pid\n");
		const again = takeLock(path);
		assert.equal(typeof again, "function");
		again();
		writeFileSync(path, "424242\n");
		assert.equal(typeof takeLock(path, { alive: () => false }), "function");
	} finally {
		rmSync(dir, { recursive: true, force: true });
	}
});

test("schedule: the launchd job runs the relay with the notify flags, and the README fills every placeholder", () => {
	const plist = readFileSync(
		new URL("../launchd/med.jacks.worm-relay.plist", import.meta.url),
		"utf8",
	);
	const strings = [...plist.matchAll(/<string>([^<]*)<\/string>/g)].map(
		(found) => found[1],
	);
	const program = strings.slice(0, strings.indexOf("__CLOUD__"));
	assert.deepEqual(program.slice(0, 3), [
		"med.jacks.worm-relay",
		"__NODE__",
		"__CLOUD__/scripts/questions.mjs",
	]);
	assert.equal(program[3], "relay");
	assert.doesNotThrow(() => notifyOption(options(program.slice(4)).named));
	assert.match(plist, /<key>StartInterval<\/key>\s*<integer>900<\/integer>/);
	const readme = readFileSync(new URL("../README.md", import.meta.url), "utf8");
	const placeholders = new Set(plist.match(/__[A-Z]+__/g));
	assert.deepEqual([...placeholders].sort(), [
		"__CLOUD__",
		"__HOME__",
		"__NODE__",
		"__PATH__",
	]);
	for (const placeholder of placeholders)
		assert.ok(readme.includes(`s|${placeholder}|`), placeholder);
});
