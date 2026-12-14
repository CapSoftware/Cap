import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import * as transcription from "../../src/transcribe.mjs";

test("live word requests accept successful silence and do not retry ambiguous submissions", async (t) => {
	const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ux-walk-word-job-"));
	t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
	const audio = path.join(dir, "synthetic.m4a");
	fs.writeFileSync(audio, "synthetic mocked request body");
	const old = process.env.ELEVENLABS_API_KEY;
	process.env.ELEVENLABS_API_KEY = "synthetic-test-key";
	t.after(() => {
		if (old === undefined) delete process.env.ELEVENLABS_API_KEY;
		else process.env.ELEVENLABS_API_KEY = old;
	});
	let calls = 0;
	t.mock.method(globalThis, "fetch", async () => {
		calls++;
		return new Response(JSON.stringify({ words: [] }));
	});
	assert.deepEqual(
		await transcription.transcribeWords(
			audio,
			{ transcriber: "elevenlabs" },
			{ log: () => {} },
		),
		[],
	);
	assert.equal(calls, 1);
	globalThis.fetch = async () => {
		calls++;
		throw new Error("Ambiguous dropped response");
	};
	await assert.rejects(
		transcription.transcribeWords(
			audio,
			{ transcriber: "elevenlabs" },
			{ log: () => {} },
		),
		/Ambiguous/,
	);
	assert.equal(calls, 2);
	assert.equal(fs.existsSync(path.join(dir, "transcript.srt")), false);
});

test("disabled provider makes no request and unsupported word providers are explicit", async (t) => {
	t.mock.method(globalThis, "fetch", () => {
		throw new Error("unexpected network");
	});
	assert.deepEqual(
		await transcription.transcribeWords("unused", { transcriber: "none" }),
		[],
	);
	await assert.rejects(
		transcription.transcribeWords("unused", { transcriber: "descript" }),
		/word|supported/,
	);
});

test("live requests carry real cancellation to the provider fetch", async (t) => {
	const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ux-walk-cancel-job-"));
	t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
	const audio = path.join(dir, "synthetic.m4a");
	fs.writeFileSync(audio, "synthetic mocked request body");
	const old = process.env.ELEVENLABS_API_KEY;
	process.env.ELEVENLABS_API_KEY = "synthetic-test-key";
	t.after(() => {
		if (old === undefined) delete process.env.ELEVENLABS_API_KEY;
		else process.env.ELEVENLABS_API_KEY = old;
	});
	const controller = new AbortController();
	t.mock.method(globalThis, "fetch", async (_url, options) => {
		assert.equal(options.signal, controller.signal);
		return new Promise((_resolve, reject) => {
			controller.signal.addEventListener(
				"abort",
				() => reject(controller.signal.reason),
				{ once: true },
			);
			controller.abort(new Error("Synthetic cancelled request"));
		});
	});
	await assert.rejects(
		transcription.transcribeWords(
			audio,
			{ transcriber: "elevenlabs" },
			{ signal: controller.signal, log: () => {} },
		),
		/Synthetic cancelled/,
	);
});

function withEnv(t, vars) {
	for (const [k, v] of Object.entries(vars)) {
		const old = process.env[k];
		process.env[k] = v;
		t.after(() => {
			if (old === undefined) delete process.env[k];
			else process.env[k] = old;
		});
	}
}

function noFalEnv(t) {
	const old = process.env.FAL_KEY;
	delete process.env.FAL_KEY;
	t.after(() => {
		if (old !== undefined) process.env.FAL_KEY = old;
	});
}

function silentAudio(t, seconds) {
	const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ux-walk-cf-"));
	t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
	const audio = path.join(dir, "audio.mp3");
	execFileSync("ffmpeg", [
		"-v",
		"error",
		"-f",
		"lavfi",
		"-i",
		"anullsrc=r=16000:cl=mono",
		"-t",
		String(seconds),
		audio,
	]);
	return audio;
}

test("cloudflareWords maps word times, falls back to even spacing, and applies the chunk offset", () => {
	const words = transcription.cloudflareWords(
		{
			segments: [
				{
					start: 0,
					end: 2,
					text: " hello there",
					words: [
						{ word: " hello", start: 0, end: 0.5 },
						{ word: " there", start: 0.6, end: 1 },
					],
				},
				{ start: 2, end: 4, text: "no word times" },
			],
		},
		300,
	);
	assert.deepEqual(
		words.map((w) => w.text),
		["hello", "there", "no", "word", "times"],
	);
	assert.equal(words[0].start, 300);
	assert.equal(words[1].end, 301);
	assert.equal(words[2].start, 302);
	assert.ok(Math.abs(words[4].end - 304) < 1e-9);
	assert.ok(
		words.every(
			(w) =>
				Number.isFinite(w.start) && Number.isFinite(w.end) && w.end >= w.start,
		),
	);
});

test("cloudflare provider sends 5-minute base64 chunks with the glossary prompt and offsets each chunk", async (t) => {
	const audio = silentAudio(t, 650);
	withEnv(t, { CLOUDFLARE_API_TOKEN: "synthetic-cf-token" });
	const calls = [];
	t.mock.method(globalThis, "fetch", async (url, init) => {
		calls.push({ url, init, body: JSON.parse(init.body) });
		return new Response(
			JSON.stringify({
				success: true,
				result: {
					text: "hi",
					segments: [
						{
							start: 1,
							end: 2,
							text: "hi",
							words: [{ word: "hi", start: 1, end: 2 }],
						},
					],
				},
			}),
		);
	});
	const words = await transcription.transcribeWords(
		audio,
		{
			transcriber: "cloudflare",
			language: "en",
			cloudflareAccountId: "acct123",
		},
		{ terms: ["Sengi", "Worm"], log: () => {} },
	);
	assert.equal(calls.length, 3);
	assert.equal(
		calls[0].url,
		"https://api.cloudflare.com/client/v4/accounts/acct123/ai/run/@cf/openai/whisper-large-v3-turbo",
	);
	assert.equal(calls[0].init.method, "POST");
	assert.equal(
		calls[0].init.headers.authorization,
		"Bearer synthetic-cf-token",
	);
	assert.equal(calls[0].body.language, "en");
	assert.equal(calls[0].body.vad_filter, true);
	assert.equal(calls[0].body.initial_prompt, "Sengi, Worm");
	assert.ok(Buffer.from(calls[0].body.audio, "base64").length > 1000);
	assert.deepEqual(
		words.map((w) => w.start),
		[1, 301, 601],
	);
	assert.equal(words.provider, "cloudflare");
});

test("cloudflare provider reports HTTP and API errors without the token", async (t) => {
	const audio = silentAudio(t, 5);
	withEnv(t, { CLOUDFLARE_API_TOKEN: "synthetic-cf-token" });
	t.mock.method(
		globalThis,
		"fetch",
		async () =>
			new Response(
				'{"success":false,"errors":[{"code":10000,"message":"Authentication error"}]}',
				{ status: 403 },
			),
	);
	await assert.rejects(
		transcription.transcribeWords(
			audio,
			{ transcriber: "cloudflare" },
			{ log: () => {} },
		),
		(e) =>
			/Cloudflare 403/.test(e.message) &&
			!e.message.includes("synthetic-cf-token"),
	);
	globalThis.fetch = async () =>
		new Response('{"success":false,"errors":[{"message":"bad"}]}');
	await assert.rejects(
		transcription.transcribeWords(
			audio,
			{ transcriber: "cloudflare" },
			{ log: () => {} },
		),
		/Cloudflare error/,
	);
});

const NO_FAL = { falKeychainItem: "uxw-test-absent-item" };
const QUOTA = JSON.stringify({
	detail: {
		status: "quota_exceeded",
		code: "quota_exceeded",
		message: "out of credits",
	},
});

test("an ElevenLabs quota error goes directly to Whisper even when fal is also configured", async (t) => {
	const audio = silentAudio(t, 5);
	withEnv(t, {
		ELEVENLABS_API_KEY: "synthetic-el",
		CLOUDFLARE_API_TOKEN: "synthetic-cf",
	});
	withEnv(t, { FAL_KEY: "synthetic-fal" });
	const urls = [];
	t.mock.method(globalThis, "fetch", async (url) => {
		urls.push(String(url));
		if (String(url).includes("elevenlabs"))
			return new Response(QUOTA, { status: 401 });
		return new Response(
			JSON.stringify({
				success: true,
				result: { segments: [{ start: 0, end: 1, text: "ok" }] },
			}),
		);
	});
	const logs = [];
	const words = await transcription.transcribeWords(
		audio,
		{ transcriber: "elevenlabs", ...NO_FAL },
		{ log: (m) => logs.push(m) },
	);
	assert.equal(
		urls.filter((u) => u.includes("elevenlabs")).length,
		1,
		"ElevenLabs is not asked again",
	);
	assert.equal(urls.filter((u) => u.includes("cloudflare")).length, 1);
	assert.equal(words.provider, "cloudflare");
	assert.deepEqual(
		words.map((w) => w.text),
		["ok"],
	);
	assert.ok(logs.some((m) => /out of credits/.test(m)));
	assert.equal(urls.length, 2);
});

test("an ElevenLabs quota error with no Cloudflare token fails and never retries the billable provider", async (t) => {
	const audio = silentAudio(t, 5);
	withEnv(t, { ELEVENLABS_API_KEY: "synthetic-el" });
	noFalEnv(t);
	delete process.env.CLOUDFLARE_API_TOKEN;
	let calls = 0;
	t.mock.method(globalThis, "fetch", async () => {
		calls++;
		return new Response(QUOTA, { status: 401 });
	});
	await assert.rejects(
		transcription.transcribeWords(
			audio,
			{
				transcriber: "elevenlabs",
				cloudflareKeychainItem: "uxw-test-absent-item",
				cloudflareWrangler: false,
				...NO_FAL,
			},
			{ log: () => {} },
		),
		/ElevenLabs 401/,
	);
	assert.equal(calls, 1);
});

test("rejected ElevenLabs credentials, rate limits and outages go directly to Whisper", async (t) => {
	const audio = silentAudio(t, 1);
	withEnv(t, {
		ELEVENLABS_API_KEY: "synthetic-el",
		CLOUDFLARE_API_TOKEN: "synthetic-cf",
		FAL_KEY: "synthetic-fal",
	});
	let status;
	const hosts = [];
	t.mock.method(globalThis, "fetch", async (url) => {
		hosts.push(new URL(url).hostname);
		if (url.includes("elevenlabs"))
			return new Response("unavailable", { status });
		return Response.json({
			success: true,
			result: { segments: [{ start: 0, end: 1, text: "ok" }] },
		});
	});
	for (status of [401, 403, 429, 503]) {
		await transcription.transcribe(
			audio,
			{ transcriber: "elevenlabs" },
			{ log: () => {} },
		);
		assert.deepEqual(hosts.splice(0), [
			"api.elevenlabs.io",
			"api.cloudflare.com",
		]);
	}
	status = 422;
	await assert.rejects(
		transcription.transcribeWords(
			audio,
			{ transcriber: "elevenlabs" },
			{ log: () => {} },
		),
		/ElevenLabs 422/,
	);
	assert.deepEqual(hosts, ["api.elevenlabs.io"]);
});

test("missing ElevenLabs key uses configured Whisper before sending any audio", async (t) => {
	const audio = silentAudio(t, 1);
	withEnv(t, { ELEVENLABS_API_KEY: "", CLOUDFLARE_API_TOKEN: "synthetic-cf" });
	const cfg = {
		transcriber: "elevenlabs",
		elevenlabsKeychainItem: "uxw-test-absent-item",
	};
	assert.equal(transcription.transcriberProblem(cfg), null);
	t.mock.method(globalThis, "fetch", async (url) => {
		assert.equal(new URL(url).hostname, "api.cloudflare.com");
		return Response.json({ success: true, result: { segments: [] } });
	});
	const words = await transcription.transcribeWords(audio, cfg, {
		log: () => {},
	});
	assert.equal(words.provider, "cloudflare");
});

test("a failed Cloudflare fallback is not retried and ElevenLabs is not asked a second time", async (t) => {
	const audio = silentAudio(t, 5);
	withEnv(t, {
		ELEVENLABS_API_KEY: "synthetic-el",
		CLOUDFLARE_API_TOKEN: "synthetic-cf",
	});
	noFalEnv(t);
	const urls = [];
	t.mock.method(globalThis, "fetch", async (url) => {
		urls.push(String(url));
		return String(url).includes("elevenlabs")
			? new Response(QUOTA, { status: 401 })
			: new Response("boom", { status: 500 });
	});
	await assert.rejects(
		transcription.transcribe(
			audio,
			{ transcriber: "elevenlabs", ...NO_FAL },
			{ log: () => {} },
		),
		/Cloudflare 500/,
	);
	assert.equal(urls.filter((u) => u.includes("elevenlabs")).length, 1);
	assert.equal(urls.filter((u) => u.includes("cloudflare")).length, 1);
});

test("transcribe() writes the provider that answered after a quota fallback", async (t) => {
	const audio = silentAudio(t, 5);
	withEnv(t, {
		ELEVENLABS_API_KEY: "synthetic-el",
		CLOUDFLARE_API_TOKEN: "synthetic-cf",
	});
	noFalEnv(t);
	t.mock.method(globalThis, "fetch", async (url) =>
		String(url).includes("elevenlabs")
			? new Response(QUOTA, { status: 401 })
			: new Response(
					JSON.stringify({
						success: true,
						result: { segments: [{ start: 0, end: 1, text: "hello world" }] },
					}),
				),
	);
	const srt = await transcription.transcribe(
		audio,
		{ transcriber: "elevenlabs", ...NO_FAL },
		{ log: () => {} },
	);
	assert.match(fs.readFileSync(srt, "utf8"), /hello world/);
	assert.equal(
		fs
			.readFileSync(path.join(path.dirname(audio), "transcriber"), "utf8")
			.trim(),
		"cloudflare",
	);
});

// fal.ai: storage upload, queue submit, poll, result. Scribe's words come back as from ElevenLabs.
function falFetch(
	urls,
	{
		result = {
			words: [
				{
					text: "hi",
					start: 0,
					end: 0.4,
					type: "word",
					speaker_id: "speaker_0",
				},
				{
					text: " ",
					start: 0.4,
					end: 0.5,
					type: "spacing",
					speaker_id: "speaker_0",
				},
				{
					text: "there",
					start: 0.5,
					end: 0.9,
					type: "word",
					speaker_id: "speaker_1",
				},
			],
		},
		elevenlabs,
	} = {},
) {
	let polls = 0;
	return async (url, init = {}) => {
		const u = String(url);
		urls.push({ url: u, init });
		if (u.includes("api.elevenlabs.io")) return elevenlabs();
		if (u.includes("/storage/upload/initiate"))
			return new Response(
				JSON.stringify({
					upload_url: "https://upload.example/put",
					file_url: "https://cdn.example/audio.mp3",
				}),
			);
		if (u === "https://upload.example/put") return new Response("");
		if (
			u === "https://queue.fal.run/fal-ai/elevenlabs/speech-to-text/scribe-v2"
		)
			return new Response(
				JSON.stringify({
					request_id: "r1",
					status_url: "https://queue.example/status",
					response_url: "https://queue.example/result",
				}),
			);
		if (u === "https://queue.example/status")
			return new Response(
				JSON.stringify({ status: polls++ ? "COMPLETED" : "IN_QUEUE" }),
			);
		if (u === "https://queue.example/result")
			return new Response(JSON.stringify(result));
		throw new Error(`unexpected ${u}`);
	};
}

test("fal provider uploads, submits Scribe with diarization and the glossary, and keeps speakers", async (t) => {
	const audio = silentAudio(t, 1);
	withEnv(t, { FAL_KEY: "synthetic-fal" });
	t.mock.method(globalThis, "setTimeout", (f) => {
		f();
		return 0;
	});
	const urls = [];
	t.mock.method(globalThis, "fetch", falFetch(urls));
	const words = await transcription.transcribeWords(
		audio,
		{ transcriber: "fal", language: "en" },
		{ terms: ["Sengi", "Worm"], log: () => {} },
	);
	assert.deepEqual(
		words.map((w) => [w.text, w.speaker]),
		[
			["hi", "speaker_0"],
			["there", "speaker_1"],
		],
	);
	assert.equal(words.provider, "fal");
	const submit = urls.find((c) => c.url.startsWith("https://queue.fal.run/"));
	const body = JSON.parse(submit.init.body);
	assert.equal(body.audio_url, "https://cdn.example/audio.mp3");
	assert.equal(body.diarize, true);
	assert.deepEqual(body.keyterms, ["Sengi", "Worm"]);
	assert.equal(submit.init.headers.authorization, "Key synthetic-fal");
});

test("fal provider reports HTTP errors without the key", async (t) => {
	const audio = silentAudio(t, 1);
	withEnv(t, { FAL_KEY: "synthetic-fal" });
	t.mock.method(
		globalThis,
		"fetch",
		async () => new Response("denied", { status: 403 }),
	);
	await assert.rejects(
		transcription.transcribeWords(
			audio,
			{ transcriber: "fal" },
			{ log: () => {} },
		),
		(e) =>
			/fal\.ai upload 403/.test(e.message) &&
			!e.message.includes("synthetic-fal"),
	);
});

test("an ElevenLabs quota error still goes to fal.ai when Cloudflare is unavailable", async (t) => {
	const audio = silentAudio(t, 1);
	withEnv(t, {
		ELEVENLABS_API_KEY: "synthetic-el",
		CLOUDFLARE_API_TOKEN: "",
		FAL_KEY: "synthetic-fal",
	});
	t.mock.method(globalThis, "setTimeout", (f) => {
		f();
		return 0;
	});
	const urls = [];
	t.mock.method(
		globalThis,
		"fetch",
		falFetch(urls, { elevenlabs: () => new Response(QUOTA, { status: 401 }) }),
	);
	const words = await transcription.transcribeWords(
		audio,
		{
			transcriber: "elevenlabs",
			cloudflareKeychainItem: "uxw-test-absent-item",
			cloudflareWrangler: false,
		},
		{ log: () => {} },
	);
	assert.equal(words.provider, "fal");
	assert.equal(
		urls.filter((c) => c.url.includes("api.elevenlabs.io")).length,
		1,
		"ElevenLabs is not asked again",
	);
	assert.equal(urls.filter((c) => c.url.includes("cloudflare")).length, 0);
	assert.equal(
		urls.filter((c) => c.url.startsWith("https://queue.fal.run/")).length,
		1,
	);
});

test("a fal failure after the job was accepted is not submitted again", async (t) => {
	const audio = silentAudio(t, 1);
	withEnv(t, { FAL_KEY: "synthetic-fal" });
	t.mock.method(globalThis, "setTimeout", (f) => {
		f();
		return 0;
	});
	const urls = [];
	const base = falFetch(urls);
	t.mock.method(globalThis, "fetch", async (url, init) =>
		String(url) === "https://queue.example/status"
			? new Response(JSON.stringify({ status: "FAILED" }))
			: base(url, init),
	);
	await assert.rejects(
		transcription.transcribe(audio, { transcriber: "fal" }, { log: () => {} }),
		/fal\.ai job r1/,
	);
	assert.equal(
		urls.filter((c) => c.url.startsWith("https://queue.fal.run/")).length,
		1,
		"one submission only",
	);
});

test("fal reads the same job again after a dropped status read", async (t) => {
	const audio = silentAudio(t, 1);
	withEnv(t, { FAL_KEY: "synthetic-fal" });
	t.mock.method(globalThis, "setTimeout", (f) => {
		f();
		return 0;
	});
	const urls = [];
	const base = falFetch(urls);
	let dropped = 0;
	t.mock.method(globalThis, "fetch", async (url, init) => {
		if (String(url) === "https://queue.example/status" && !dropped++)
			throw new Error("socket hang up");
		return base(url, init);
	});
	const words = await transcription.transcribeWords(
		audio,
		{ transcriber: "fal" },
		{ log: () => {} },
	);
	assert.deepEqual(
		words.map((w) => w.text),
		["hi", "there"],
	);
	assert.equal(
		urls.filter((c) => c.url.startsWith("https://queue.fal.run/")).length,
		1,
	);
});

test("a fal job stopped by a timeout is cancelled, keeps the timeout and is marked submitted", async (t) => {
	const audio = silentAudio(t, 1);
	withEnv(t, { FAL_KEY: "synthetic-fal" });
	const urls = [];
	const base = falFetch(urls);
	const controller = new AbortController();
	t.mock.method(globalThis, "fetch", async (url, init) => {
		if (String(url) === "https://queue.example/status") {
			controller.abort(
				new DOMException("The operation timed out.", "TimeoutError"),
			);
			throw controller.signal.reason;
		}
		if (String(url) === "https://queue.example/cancel") {
			urls.push({ url: String(url), init });
			return new Response("{}");
		}
		const r = await base(url, init);
		if (String(url).startsWith("https://queue.fal.run/"))
			return new Response(
				JSON.stringify({
					request_id: "r1",
					status_url: "https://queue.example/status",
					response_url: "https://queue.example/result",
					cancel_url: "https://queue.example/cancel",
				}),
			);
		return r;
	});
	await assert.rejects(
		transcription.transcribeWords(
			audio,
			{ transcriber: "fal" },
			{ log: () => {}, signal: controller.signal },
		),
		(e) =>
			e.submitted === true &&
			e.name === "TimeoutError" &&
			/timed out.*fal\.ai job r1/.test(e.message),
	);
	assert.equal(
		urls.filter((c) => c.url === "https://queue.example/cancel").length,
		1,
	);
	assert.equal(
		urls.filter((c) => c.url.startsWith("https://queue.fal.run/")).length,
		1,
	);
});

test("a fal submit accepted with an unreadable body is not submitted again", async (t) => {
	const audio = silentAudio(t, 1);
	withEnv(t, { FAL_KEY: "synthetic-fal" });
	const urls = [];
	const base = falFetch(urls);
	t.mock.method(globalThis, "fetch", async (url, init) => {
		if (!String(url).startsWith("https://queue.fal.run/"))
			return base(url, init);
		urls.push({ url: String(url) });
		return new Response("<html>");
	});
	await assert.rejects(
		transcription.transcribe(audio, { transcriber: "fal" }, { log: () => {} }),
		(e) => e.submitted === true,
	);
	assert.equal(
		urls.filter((c) => c.url.startsWith("https://queue.fal.run/")).length,
		1,
	);
});

test("a signed-in Wrangler installation gives live jobs Whisper without a token or fal upload", async (t) => {
	const audio = silentAudio(t, 1);
	const dir = path.dirname(audio);
	const bin = path.join(dir, "bin");
	fs.mkdirSync(bin);
	fs.writeFileSync(
		path.join(dir, "package.json"),
		JSON.stringify({ name: "wrangler", main: "index.cjs" }),
	);
	fs.writeFileSync(
		path.join(bin, "wrangler"),
		`#!/bin/sh
[ "$1" = "whoami" ] && [ "$2" = "--json" ] || exit 1
echo '{"loggedIn":true,"accounts":[{"id":"acct"}]}'
`,
		{ mode: 0o700 },
	);
	fs.writeFileSync(
		path.join(dir, "index.cjs"),
		`
const fs = require("node:fs");
const assert = require("node:assert/strict");
exports.getPlatformProxy = async (opts) => {
	const config = JSON.parse(fs.readFileSync(opts.configPath));
	assert.equal(config.account_id, "acct");
	assert.equal(config.ai.remote, true);
	assert.equal(opts.persist, false);
	return {
		env: { AI: { run: async (model, body) => {
			assert.equal(model, "@cf/openai/whisper-large-v3-turbo");
			assert.ok(body.audio.length);
			assert.equal(body.language, "es");
			return { segments: [{ text: "hola", start: 0, end: 1 }] };
		} } },
		dispose: async () => fs.writeFileSync(__dirname + "/disposed", opts.configPath)
	};
};
`,
	);
	withEnv(t, {
		PATH: `${bin}:${process.env.PATH}`,
		ELEVENLABS_API_KEY: "synthetic-el",
		CLOUDFLARE_API_TOKEN: "",
		FAL_KEY: "synthetic-fal",
	});
	t.mock.method(globalThis, "fetch", async (url) => {
		assert.equal(new URL(url).hostname, "api.elevenlabs.io");
		return new Response(QUOTA, { status: 401 });
	});
	const cfg = {
		transcriber: "elevenlabs",
		language: "es",
		cloudflareAccountId: "acct",
		cloudflareKeychainItem: "uxw-test-absent-item",
	};
	const words = await transcription.transcribeWords(audio, cfg, {
		log: () => {},
	});
	assert.equal(words.provider, "cloudflare");
	assert.equal(words[0].text, "hola");
	assert.equal(
		fs.existsSync(fs.readFileSync(path.join(dir, "disposed"), "utf8")),
		false,
	);
	assert.equal(
		await transcription.canTranscribe({
			...cfg,
			transcriber: "cloudflare",
			cloudflareAccountId: "wrong",
		}),
		false,
	);
});
