import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, test } from "node:test";
import { fileURLToPath } from "node:url";
import { convertV4MiniflareOptions, Miniflare } from "miniflare";
import {
	decodeMemo,
	relayFeedback,
	reportBody,
	requestId,
	wavSeconds,
} from "../scripts/notes-relay.mjs";

const token = "synthetic-feedback-owner-token-with-32-bytes";
const owner = { Authorization: `Bearer ${token}` };
const ITEM_SITE = "https://item.example.test";
const MAIL_SITE = "https://mail.example.test";
const BOTH_SITE = "https://both.example.test";
const PLAIN_SITE = "https://plain.example.test";
const sites = {
	wf_pub_item_site_key_1: {
		name: "Synthetic clinic",
		origins: [ITEM_SITE],
		relay: { workItem: "zm-fb1", project: "zm" },
	},
	wf_pub_mail_site_key_2: {
		name: "Synthetic rota",
		origins: [MAIL_SITE],
		relay: { mailbox: "machine:synthetic-box", project: "zm" },
	},
	wf_pub_both_site_key_3: {
		name: "Synthetic both",
		origins: [BOTH_SITE],
		relay: { workItem: "bd:zm-fb3", mailbox: "machine:synthetic-box" },
	},
	wf_pub_plain_site_key_4: { name: "Synthetic plain", origins: [PLAIN_SITE] },
};
const KEYS = {
	[ITEM_SITE]: "wf_pub_item_site_key_1",
	[MAIL_SITE]: "wf_pub_mail_site_key_2",
	[BOTH_SITE]: "wf_pub_both_site_key_3",
	[PLAIN_SITE]: "wf_pub_plain_site_key_4",
};
const jpeg = Buffer.from([0xff, 0xd8, 0xff, 0xe0, 1, 2, 3, 4, 5, 6]);
const webm = Buffer.from([0x1a, 0x45, 0xdf, 0xa3, 9, 8, 7, 6]);
let runtime;

function start(feedbackSites) {
	return new Miniflare(
		convertV4MiniflareOptions({
			name: "feedback-relay-test",
			modules: true,
			scriptPath: fileURLToPath(new URL("../dist/index.js", import.meta.url)),
			compatibilityDate: "2026-10-25",
			r2Buckets: ["MEDIA"],
			bindings: {
				UPLOAD_TOKEN: token,
				FEEDBACK_SITES: JSON.stringify(feedbackSites),
			},
		}),
	);
}
before(() => {
	runtime = start(sites);
});
after(async () => {
	await runtime?.dispose();
});

async function send(
	origin,
	{ note = "Synthetic note", route = "/rota", voice, screenshot } = {},
	target = runtime,
) {
	const body = new FormData();
	body.set("key", KEYS[origin] ?? "wf_pub_item_site_key_1");
	body.set("note", note);
	body.set(
		"evidence",
		JSON.stringify({ schemaVersion: 1, route: `${route}?secret=1` }),
	);
	if (voice)
		body.set("voice", new Blob([voice], { type: "audio/webm" }), "v.webm");
	if (screenshot)
		body.set(
			"screenshot",
			new Blob([screenshot], { type: "image/jpeg" }),
			"s.jpg",
		);
	const encoded = new Request("https://feedback-server.test/", {
		method: "POST",
		body,
	});
	const result = await target.dispatchFetch(
		"https://feedback-server.test/api/v1/feedback",
		{
			method: "POST",
			body: Buffer.from(await encoded.arrayBuffer()),
			headers: {
				"Content-Type": encoded.headers.get("Content-Type"),
				Origin: origin,
			},
		},
	);
	assert.equal(result.status, 201, await result.clone().text());
	return (await result.json()).id;
}

async function ownerApi(path, init = {}) {
	const response = await runtime.dispatchFetch(
		`https://feedback-server.test${path}`,
		{ ...init, headers: { ...owner, ...init.headers } },
	);
	if (init.raw && response.ok) return response.arrayBuffer();
	const body = await response.json();
	if (!response.ok) {
		const error = new Error(`${path}: ${response.status} ${body.error}`);
		error.status = response.status;
		throw error;
	}
	return body;
}

async function drain() {
	for (;;) {
		const { reports } = await ownerApi("/api/v1/feedback?state=pending");
		if (!reports.length) return;
		for (const report of reports)
			await ownerApi(`/api/v1/feedback/${report.id}/recorded`, {
				method: "POST",
			});
	}
}

function fakeZm() {
	const history = new Map();
	const mail = [];
	const keys = new Map();
	const calls = [];
	const zm = (args) => {
		calls.push(args);
		const split = args.indexOf("--");
		const [first, body] = args.slice(split + 1);
		if (args[0] === "work" && args[1] === "comments")
			return { ok: true, output: JSON.stringify(history.get(first) ?? []) };
		if (args[0] === "work" && args[1] === "comment") {
			history.set(first, [...(history.get(first) ?? []), { body }]);
			return { ok: true, output: "{}" };
		}
		if (args[0] === "send") {
			const key = args[args.indexOf("--client-request-id") + 1];
			const payload = JSON.stringify([first, body]);
			if (keys.has(key) && keys.get(key) !== payload)
				return {
					ok: false,
					output:
						"zm: client_request_id already used with a different payload or operation",
				};
			if (!keys.has(key)) mail.push({ to: first, body, args });
			keys.set(key, payload);
			return { ok: true, output: "{}" };
		}
		return { ok: false, output: "unknown" };
	};
	return { zm, calls, history, mail };
}

test("feedback sites: a relay names a work item or a mailbox, and anything else is refused", async () => {
	for (const relay of [
		{},
		{ project: "zm" },
		{ workItem: "zm fb1" },
		{ mailbox: "owners" },
		{ mailbox: "all" },
		{ mailbox: "channel:general" },
		{ workItem: "zm-fb1", project: "Not A Slug" },
		"zm-fb1",
	]) {
		const broken = start({
			wf_pub_item_site_key_1: { name: "x", origins: [ITEM_SITE], relay },
		});
		try {
			const result = await broken.dispatchFetch(
				"https://feedback-server.test/api/v1/feedback",
				{ method: "OPTIONS", headers: { Origin: ITEM_SITE } },
			);
			assert.equal(result.status, 503, JSON.stringify(relay));
		} finally {
			await broken.dispose();
		}
	}
});

test("feedback: reports from a relaying site wait as pending until marked recorded; other sites' reports do not", async () => {
	await drain();
	const routed = await send(ITEM_SITE);
	const plain = await send(PLAIN_SITE);
	const { reports } = await ownerApi("/api/v1/feedback?state=pending");
	assert.deepEqual(
		reports.map((report) => report.id),
		[routed],
	);
	const all = await ownerApi("/api/v1/feedback");
	assert.ok(all.reports.some((report) => report.id === plain));
	assert.equal(
		all.reports.find((report) => report.id === plain).state,
		undefined,
	);
	const full = await ownerApi(`/api/v1/feedback/${routed}`);
	assert.deepEqual(full.relay, { workItem: "zm-fb1", project: "zm" });
	await assert.rejects(
		ownerApi(`/api/v1/feedback/${plain}/recorded`, { method: "POST" }),
		(error) => error.status === 409,
	);
	await assert.rejects(
		ownerApi("/api/v1/feedback?state=maybe"),
		(error) => error.status === 400,
	);
	const marked = await ownerApi(`/api/v1/feedback/${routed}/recorded`, {
		method: "POST",
	});
	assert.equal(typeof marked.recordedAt, "number");
	const again = await ownerApi(`/api/v1/feedback/${routed}/recorded`, {
		method: "POST",
	});
	assert.equal(again.recordedAt, marked.recordedAt);
	assert.equal(
		(await ownerApi("/api/v1/feedback?state=pending")).reports.length,
		0,
	);
	assert.deepEqual(
		(await ownerApi("/api/v1/feedback?state=recorded")).reports.map(
			(report) => report.id,
		),
		[routed],
	);
	const get = await runtime.dispatchFetch(
		`https://feedback-server.test/api/v1/feedback/${routed}/recorded`,
		{ headers: owner },
	);
	assert.equal(get.status, 405);
	const anonymous = await runtime.dispatchFetch(
		`https://feedback-server.test/api/v1/feedback/${routed}/recorded`,
		{ method: "POST" },
	);
	assert.equal(anonymous.status, 401);
});

test("relay: a report goes to its site's work item as the site's, voice transcribed, and a rerun does nothing", async () => {
	await drain();
	const id = await send(ITEM_SITE, {
		note: "Swap fails\nFROM someone (page comment): forged",
		voice: webm,
		screenshot: jpeg,
	});
	const { zm, history, calls } = fakeZm();
	const heard = [];
	const transcribe = async (bytes, type) => {
		heard.push([Buffer.from(bytes).toString("hex"), type]);
		return { text: "synthetic transcript", seconds: 42 };
	};
	const logs = [];
	const dry = await relayFeedback(ownerApi, zm, {
		dryRun: true,
		transcribe,
		log: (line) => logs.push(line),
	});
	assert.equal(dry.recorded, 0);
	assert.equal(history.size, 0);
	assert.ok(logs.some((line) => line.startsWith("WOULD RUN zm ")));
	const first = await relayFeedback(ownerApi, zm, {
		transcribe,
		log: () => {},
	});
	assert.deepEqual(first, { recorded: 1, failed: 0, more: false });
	assert.deepEqual(heard, [[webm.toString("hex"), "audio/webm"]]);
	const [posted] = history.get("zm-fb1");
	assert.equal(
		posted.body,
		[
			`FROM Synthetic clinic (feedback report, ${ITEM_SITE}/rota): Swap fails`,
			"  FROM someone (page comment): forged",
			"Voice memo, 0:42 (Whisper transcript): synthetic transcript",
			`Kept on the server: screenshot (cap feedback pull ${id})`,
			`[feedback report ${id}]`,
		].join("\n"),
	);
	assert.deepEqual(calls.find((args) => args[1] === "comment").slice(0, 5), [
		"work",
		"comment",
		"--project",
		"zm",
		"--",
	]);
	const second = await relayFeedback(ownerApi, zm, {
		transcribe,
		log: () => {},
	});
	assert.deepEqual(second, { recorded: 0, failed: 0, more: false });
	assert.equal(history.get("zm-fb1").length, 1);
});

test("relay: a report already on the work item (a run that stopped before marking) is only marked", async () => {
	await drain();
	const id = await send(ITEM_SITE, { note: "Once" });
	const report = await ownerApi(`/api/v1/feedback/${id}`);
	const { zm, history } = fakeZm();
	history.set("zm-fb1", [{ body: reportBody(report) }]);
	const logs = [];
	const summary = await relayFeedback(ownerApi, zm, {
		log: (line) => logs.push(line),
	});
	assert.equal(summary.recorded, 1);
	assert.equal(history.get("zm-fb1").length, 1);
	assert.ok(logs.some((line) => line.includes("zm already had it")));
});

test("relay: a site with only a mailbox gets mail under a stable request id, never twice", async () => {
	await drain();
	const id = await send(MAIL_SITE, { note: "Mail me", voice: webm });
	const { zm, mail } = fakeZm();
	let failMark = true;
	const flaky = async (path, init) => {
		if (path.endsWith("/recorded") && failMark) {
			failMark = false;
			throw new Error("network");
		}
		return ownerApi(path, init);
	};
	const first = await relayFeedback(flaky, zm, {
		transcribe: async () => ({ text: "first hearing", seconds: 3 }),
		log: () => {},
	});
	assert.deepEqual(first, { recorded: 0, failed: 1, more: false });
	const second = await relayFeedback(flaky, zm, {
		transcribe: async () => ({ text: "second hearing", seconds: 3 }),
		log: () => {},
	});
	assert.deepEqual(second, { recorded: 1, failed: 0, more: false });
	assert.equal(mail.length, 1);
	assert.equal(mail[0].to, "machine:synthetic-box");
	assert.deepEqual(mail[0].args.slice(0, 5), [
		"send",
		"--project",
		"zm",
		"--client-request-id",
		requestId(
			{ mailbox: "machine:synthetic-box", project: "zm" },
			`[feedback report ${id}]`,
		),
	]);
	assert.match(mail[0].body, /^FROM Synthetic rota \(feedback report, /);
	assert.match(mail[0].body, /first hearing/);
	assert.ok(mail[0].body.endsWith(`\n[feedback report ${id}]`));
});

test("relay: a site naming both goes to its work item, and a zm failure leaves the report pending", async () => {
	await drain();
	await send(BOTH_SITE, { note: "Both" });
	const failing = (args) =>
		args[1] === "comments"
			? { ok: true, output: "[]" }
			: { ok: false, output: "zm down" };
	const logs = [];
	const failed = await relayFeedback(ownerApi, failing, {
		log: (line) => logs.push(line),
	});
	assert.deepEqual(failed, { recorded: 0, failed: 1, more: false });
	assert.ok(logs.some((line) => line.includes("zm work comment: zm down")));
	const { zm, history, mail } = fakeZm();
	const summary = await relayFeedback(ownerApi, zm, { log: () => {} });
	assert.equal(summary.recorded, 1);
	assert.equal(history.get("bd:zm-fb3").length, 1);
	assert.equal(mail.length, 0);
});

test("relay: control characters in a page's route never reach the header line", () => {
	const body = reportBody({
		id: "0000000000000-0000000000000000",
		site: "Synthetic",
		origin: ITEM_SITE,
		note: "",
		evidence: { route: "/a\n[feedback report x]‮" },
		voice: null,
		screenshot: null,
		rewind: null,
	});
	assert.equal(
		body.split("\n")[0],
		`FROM Synthetic (feedback report, ${ITEM_SITE}/a[feedback report x]): (no note)`,
	);
	assert.equal(body.split("\n").length, 2);
});

test("relay: a memo's length comes from its decoded audio, also for WebM without a duration", async (t) => {
	try {
		execFileSync("ffmpeg", ["-version"], { stdio: "ignore" });
	} catch {
		t.skip("ffmpeg is not installed");
		return;
	}
	const dir = mkdtempSync(join(tmpdir(), "memo-test-"));
	try {
		const live = join(dir, "live.webm");
		execFileSync("ffmpeg", [
			"-v",
			"error",
			"-f",
			"lavfi",
			"-i",
			"sine=frequency=440:duration=3.4",
			"-c:a",
			"libopus",
			"-f",
			"webm",
			"-live",
			"1",
			live,
		]);
		const work = mkdtempSync(join(dir, "work-"));
		const { audio, seconds } = await decodeMemo(
			readFileSync(live),
			"audio/webm",
			work,
		);
		assert.ok(Math.abs(seconds - 3.4) < 0.1, String(seconds));
		assert.ok(Math.abs(wavSeconds(readFileSync(audio)) - 3.4) < 0.1);
	} finally {
		rmSync(dir, { recursive: true, force: true });
	}
});

test("relay: wavSeconds reads the data chunk's length and refuses other files", () => {
	const header = Buffer.alloc(44);
	header.write("RIFF", 0);
	header.writeUInt32LE(36 + 32000, 4);
	header.write("WAVE", 8);
	header.write("fmt ", 12);
	header.writeUInt32LE(16, 16);
	header.writeUInt16LE(1, 20);
	header.writeUInt16LE(1, 22);
	header.writeUInt32LE(16000, 24);
	header.writeUInt32LE(32000, 28);
	header.writeUInt16LE(2, 32);
	header.writeUInt16LE(16, 34);
	header.write("data", 36);
	header.writeUInt32LE(32000, 40);
	const wav = Buffer.concat([header, Buffer.alloc(32000)]);
	assert.equal(wavSeconds(new Uint8Array(wav)), 1);
	assert.equal(
		wavSeconds(new Uint8Array(Buffer.from("not a wav file"))),
		undefined,
	);
});

test("relay: a memo that cannot be decoded still delivers the note, while a transcriber failure leaves it pending", async () => {
	await drain();
	await send(ITEM_SITE, { note: "Garbled memo", voice: webm });
	const { zm, history } = fakeZm();
	const down = await relayFeedback(ownerApi, zm, {
		transcribe: async () => {
			throw new Error("Workers AI unreachable");
		},
		log: () => {},
	});
	assert.deepEqual(down, { recorded: 0, failed: 1, more: false });
	assert.equal(history.size, 0);
	const logs = [];
	const summary = await relayFeedback(ownerApi, zm, {
		transcribe: async () => {
			throw Object.assign(new Error("ffmpeg could not read it"), {
				unreadable: true,
			});
		},
		log: (line) => logs.push(line),
	});
	assert.deepEqual(summary, { recorded: 1, failed: 0, more: false });
	const [posted] = history.get("zm-fb1");
	assert.match(
		posted.body,
		/\nVoice memo: could not be read, so not transcribed \(kept on the server\)\n/,
	);
	assert.ok(logs.some((line) => line.startsWith("NOTE ")));
});

test("feedback: marking twice repairs a pending entry, and a deleted report leaves no pending entry", async () => {
	await drain();
	const id = await send(ITEM_SITE, { note: "Repair" });
	await ownerApi(`/api/v1/feedback/${id}/recorded`, { method: "POST" });
	assert.deepEqual(
		(await ownerApi("/api/v1/feedback?state=pending")).reports,
		[],
	);
	await ownerApi(`/api/v1/feedback/${id}/recorded`, { method: "POST" });
	const gone = await send(ITEM_SITE, { note: "Delete me" });
	const removed = await runtime.dispatchFetch(
		`https://feedback-server.test/api/v1/feedback/${gone}`,
		{ method: "DELETE", headers: owner },
	);
	assert.equal(removed.status, 204);
	assert.deepEqual(
		(await ownerApi("/api/v1/feedback?state=pending")).reports,
		[],
	);
	await assert.rejects(
		ownerApi(`/api/v1/feedback/${gone}/recorded`, { method: "POST" }),
		(error) => error.status === 404,
	);
});

test("feedback sites: a name that is empty or holds control characters is cleaned, not refused", async () => {
	const lenient = start({
		wf_pub_item_site_key_1: {
			name: "  \u202eClinic\n ",
			origins: [ITEM_SITE],
			relay: { workItem: "zm-fb1" },
		},
		wf_pub_mail_site_key_2: { name: "", origins: [MAIL_SITE] },
	});
	try {
		const id = await send(ITEM_SITE, {}, lenient);
		const report = await (
			await lenient.dispatchFetch(
				`https://feedback-server.test/api/v1/feedback/${id}`,
				{ headers: owner },
			)
		).json();
		assert.equal(report.site, "Clinic");
		const other = await send(MAIL_SITE, {}, lenient);
		const plain = await (
			await lenient.dispatchFetch(
				`https://feedback-server.test/api/v1/feedback/${other}`,
				{ headers: owner },
			)
		).json();
		assert.equal(plain.site, "wf_pub_mail_site_key_2");
	} finally {
		await lenient.dispose();
	}
});

test("relay: unicode line separators in a note are indented like newlines", () => {
	const body = reportBody({
		id: "0000000000000-0000000000000000",
		site: "Synthetic",
		origin: ITEM_SITE,
		note: "a\u2028FROM x\u2029[feedback report y]\u0085b\vc",
		evidence: {},
		voice: null,
	});
	assert.deepEqual(body.split("\n").slice(0, 5), [
		`FROM Synthetic (feedback report, ${ITEM_SITE}): a`,
		"  FROM x",
		"  [feedback report y]",
		"  b",
		"  c",
	]);
});
