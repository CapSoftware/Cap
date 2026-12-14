// Transcribers behind one setting (config "transcriber"): each writes transcript.srt next to the audio with
// "Speaker N:" labels, so the timeline code does not care which one ran.
//   elevenlabs  ElevenLabs Scribe: one upload, diarized words back in the same call (about $0.27 an hour)
//   assemblyai  AssemblyAI Universal: upload, submit, poll (about $0.28 an hour)
//   cloudflare  Cloudflare Workers AI Whisper (large-v3-turbo): 5-minute chunks, no speaker labels (about $0.03 an hour)
//   fal         ElevenLabs Scribe v2 run by fal.ai: the same diarized words as elevenlabs, billed to fal credits (about $0.48 an hour)
//   descript    a private Descript project per chapter (src/descript.mjs)
// Keys: env (ELEVENLABS_API_KEY, ASSEMBLYAI_API_KEY, CLOUDFLARE_API_TOKEN, FAL_KEY, DESCRIPT_API_TOKEN), else the login Keychain item named in
// config, stored by `ux-walk setup` or the app's Settings.

import { execFile } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import * as descript from "./descript.mjs";
import { keyFor, keyPresent } from "./keys.mjs";
import { signedInWrangler, whisperProxy } from "./whisper-wrangler.mjs";

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

export const PROVIDERS = {
	elevenlabs: {
		name: "ElevenLabs",
		env: "ELEVENLABS_API_KEY",
		item: (cfg) => cfg.elevenlabsKeychainItem,
		keyUrl: "https://elevenlabs.io/app/settings/api-keys",
	},
	assemblyai: {
		name: "AssemblyAI",
		env: "ASSEMBLYAI_API_KEY",
		item: (cfg) => cfg.assemblyaiKeychainItem,
		keyUrl: "https://www.assemblyai.com/dashboard/api-keys",
	},
	cloudflare: {
		name: "Cloudflare",
		env: "CLOUDFLARE_API_TOKEN",
		item: (cfg) => cfg.cloudflareKeychainItem || "ux-walk-cloudflare",
		keyUrl: "Cloudflare dashboard > My Profile > API Tokens (Workers AI)",
	},
	fal: {
		name: "fal.ai",
		env: "FAL_KEY",
		item: (cfg) => cfg.falKeychainItem || "fal-api-key",
		keyUrl: "https://fal.ai/dashboard/keys",
	},
	descript: {
		name: "Descript",
		env: "DESCRIPT_API_TOKEN",
		item: (cfg) => cfg.descriptKeychainItem,
		keyUrl: "Descript > Settings > API",
	},
};
for (const p of Object.values(PROVIDERS)) p.keychainItem = p.item;

export function providerKey(cfg, id = cfg.transcriber) {
	const p = PROVIDERS[id];
	if (!p)
		throw new Error(
			`unknown transcriber "${id}" (use ${Object.keys(PROVIDERS).join(", ")} or none)`,
		);
	return keyFor(p, cfg);
}

export function providerKeyPresent(cfg, id = cfg.transcriber) {
	const p = PROVIDERS[id];
	return !!p && keyPresent(p, cfg);
}

// Before recording: say now, not after the walk, when the chapters would get no transcript. null when fine.
export function transcriberProblem(cfg) {
	if (cfg.transcriber === "none") return null;
	try {
		providerKey(cfg);
		return null;
	} catch (e) {
		if (
			cfg.transcriber === "elevenlabs" &&
			providerKeyPresent(cfg, "cloudflare")
		)
			return null;
		return e.message;
	}
}

// Name hints from the glossaries: terms the providers accept (short phrases, no brackets).
const hints = (terms, maxWords) =>
	[...new Set((terms || []).map((t) => t.replace(/[<>{}[\]\\]/g, "").trim()))]
		.filter((t) => t && t.length < 50 && t.split(/\s+/).length <= maxWords)
		.slice(0, 1000);

const ts = (s) => {
	const ms = Math.max(0, Math.round(s * 1000));
	const p = (n, w = 2) => String(n).padStart(w, "0");
	return `${p(Math.floor(ms / 3600000))}:${p(Math.floor(ms / 60000) % 60)}:${p(Math.floor(ms / 1000) % 60)},${p(ms % 1000, 3)}`;
};

// Words [{ text, start, end, speaker }] (seconds; speaker any stable id) -> SRT, numbering voices in order of
// first speech ("Speaker 1", "Speaker 2"). A cue ends at a voice change, a pause over 1 s, a sentence end
// once 4 s long, or at 10 s.
export function wordsToSrt(words, firstVoices = []) {
	const order = [...firstVoices];
	const cues = [];
	let cur = null;
	for (const w of words) {
		if (!w.text?.trim() || w.start == null) continue;
		if (w.speaker != null && !order.includes(w.speaker)) order.push(w.speaker);
		if (
			cur &&
			(w.speaker !== cur.speaker ||
				w.start - cur.end > 1 ||
				cur.end - cur.start >= 10)
		) {
			cues.push(cur);
			cur = null;
		}
		if (!cur)
			cur = {
				start: w.start,
				end: w.end ?? w.start,
				speaker: w.speaker,
				text: w.text.trim(),
			};
		else {
			cur.text += ` ${w.text.trim()}`;
			cur.end = w.end ?? w.start;
		}
		if (/[.?!]["')]*$/.test(w.text.trim()) && cur.end - cur.start >= 4) {
			cues.push(cur);
			cur = null;
		}
	}
	if (cur) cues.push(cur);
	return cues
		.map(
			(c, i) =>
				`${i + 1}\n${ts(c.start)} --> ${ts(c.end)}\n${c.speaker != null ? `Speaker ${order.indexOf(c.speaker) + 1}: ` : ""}${c.text}\n`,
		)
		.join("\n");
}

// ElevenLabs out of credits: HTTP 401 with detail.code "quota_exceeded" (retrying cannot help).
export function isQuotaError(status, body) {
	if (status !== 401) return false;
	try {
		const d = JSON.parse(body)?.detail;
		return d?.code === "quota_exceeded" || d?.status === "quota_exceeded";
	} catch {
		return false;
	}
}

const CF_ACCOUNT = "246355770c9ff4630b40496b282a7b46";
const CF_CHUNK_S = 300;
const run = (cmd, args, signal) =>
	new Promise((resolve, reject) =>
		execFile(
			cmd,
			args,
			{ maxBuffer: 1 << 24, timeout: 600000, ...(signal ? { signal } : {}) },
			(e, out, err) =>
				e
					? reject(
							new Error(`${cmd}: ${String(err || e.message).slice(0, 300)}`),
						)
					: resolve(out),
		),
	);

// One Whisper result -> words [{ text, start, end }] (seconds, plus the chunk's offset). A segment without
// word times gets its words spread evenly over the segment.
export function cloudflareWords(result, offset = 0) {
	const out = [];
	for (const seg of result?.segments || []) {
		const timed = (seg.words || []).filter(
			(w) =>
				String(w.word ?? "").trim() &&
				Number.isFinite(w.start) &&
				Number.isFinite(w.end),
		);
		if (timed.length) {
			for (const w of timed)
				out.push({
					text: String(w.word).trim(),
					start: w.start + offset,
					end: Math.max(w.start, w.end) + offset,
				});
			continue;
		}
		const toks = String(seg.text || "")
			.trim()
			.split(/\s+/)
			.filter(Boolean);
		if (
			!toks.length ||
			!Number.isFinite(seg.start) ||
			!Number.isFinite(seg.end)
		)
			continue;
		const step = Math.max(0, seg.end - seg.start) / toks.length;
		toks.forEach((t, i) => {
			out.push({
				text: t,
				start: seg.start + i * step + offset,
				end: seg.start + (i + 1) * step + offset,
			});
		});
	}
	return out;
}

async function cloudflareAccess(cfg, signal) {
	if (providerKeyPresent(cfg, "cloudflare"))
		return { key: providerKey(cfg, "cloudflare") };
	const wrangler = await signedInWrangler(
		cfg,
		cfg.cloudflareAccountId || CF_ACCOUNT,
		signal,
	);
	return wrangler ? { wrangler } : null;
}

export async function canTranscribe(cfg) {
	return (
		providerKeyPresent(cfg) ||
		(["cloudflare", "elevenlabs"].includes(cfg.transcriber) &&
			!!(await cloudflareAccess(cfg)))
	);
}

async function cloudflare(audio, { key, wrangler, terms, cfg, log, signal }) {
	const account = cfg.cloudflareAccountId || CF_ACCOUNT;
	const url = `https://api.cloudflare.com/client/v4/accounts/${account}/ai/run/@cf/openai/whisper-large-v3-turbo`;
	const prompt = hints(terms, 5).join(", ").slice(0, 600);
	const dir = fs.mkdtempSync(path.join(os.tmpdir(), "uxw-cf-"));
	let proxy;
	let disposing;
	const dispose = () => {
		disposing ??= proxy?.dispose();
		return disposing;
	};
	try {
		await run(
			"ffmpeg",
			[
				"-v",
				"error",
				"-y",
				"-i",
				audio,
				"-vn",
				"-ac",
				"1",
				"-ar",
				"16000",
				"-c:a",
				"libmp3lame",
				"-b:a",
				"32k",
				"-f",
				"segment",
				"-segment_time",
				String(CF_CHUNK_S),
				"-reset_timestamps",
				"1",
				path.join(dir, "chunk%04d.mp3"),
			],
			signal,
		);
		const chunks = fs
			.readdirSync(dir)
			.filter((f) => f.endsWith(".mp3"))
			.sort();
		log(
			`transcribing with Cloudflare Workers AI (${chunks.length} chunk${chunks.length === 1 ? "" : "s"})`,
		);
		const all = [];
		if (wrangler) {
			proxy = await whisperProxy(wrangler, account, dir);
			signal?.addEventListener("abort", dispose, { once: true });
		}
		for (let i = 0; i < chunks.length; i++) {
			signal?.throwIfAborted();
			const body = {
				audio: fs.readFileSync(path.join(dir, chunks[i])).toString("base64"),
				language: cfg.language || "en",
				vad_filter: true,
				...(prompt ? { initial_prompt: prompt } : {}),
			};
			if (proxy) {
				const result = await proxy.env.AI.run(
					"@cf/openai/whisper-large-v3-turbo",
					body,
				);
				signal?.throwIfAborted();
				all.push(...cloudflareWords(result, i * CF_CHUNK_S));
				continue;
			}
			const r = await fetch(url, {
				method: "POST",
				headers: {
					authorization: `Bearer ${key}`,
					"content-type": "application/json",
				},
				body: JSON.stringify(body),
				signal,
			});
			const text = await r.text();
			if (!r.ok)
				throw new Error(`Cloudflare ${r.status}: ${text.slice(0, 300)}`);
			let res;
			try {
				res = JSON.parse(text);
			} catch {
				throw new Error(`Cloudflare returned non-JSON: ${text.slice(0, 120)}`);
			}
			if (res.success === false)
				throw new Error(
					`Cloudflare error: ${JSON.stringify(res.errors || res).slice(0, 300)}`,
				);
			all.push(...cloudflareWords(res.result, i * CF_CHUNK_S));
		}
		return all;
	} finally {
		signal?.removeEventListener("abort", dispose);
		try {
			await dispose();
		} finally {
			fs.rmSync(dir, { recursive: true, force: true });
		}
	}
}

// ElevenLabs Scribe v2 on fal.ai: upload to fal storage, queue the job, poll, then the same word list as elevenlabs.
// Once fal has accepted the job it is billed: a later failure is marked `submitted` so nothing submits the
// audio again, a dropped status read is tried again on the same job, and an abort cancels the job.
const FAL_MODEL = "fal-ai/elevenlabs/speech-to-text/scribe-v2";
// A sleep the signal cuts short, so a stop or timeout is noticed at once.
const waitFor = (ms, signal) =>
	new Promise((resolve) => {
		if (signal?.aborted) return resolve();
		let t;
		function done() {
			clearTimeout(t);
			signal?.removeEventListener("abort", done);
			resolve();
		}
		signal?.addEventListener("abort", done, { once: true });
		t = setTimeout(done, ms);
	});
async function fal(audio, { key, terms, cfg, log, signal }) {
	const auth = { authorization: `Key ${key}` };
	const call = async (what, url, init = {}) => {
		const r = await fetch(url, {
			...init,
			headers: {
				...auth,
				...(init.body ? { "content-type": "application/json" } : {}),
				...init.headers,
			},
			signal,
		});
		// A submit fal answered 2xx is accepted (and billed) even if its body is then lost.
		const accepted = what === "submit" && r.ok;
		let text;
		try {
			text = await r.text();
		} catch (e) {
			throw Object.assign(
				new Error(`fal.ai ${what}: ${e?.message || e}`, { cause: e }),
				accepted ? { submitted: true } : {},
			);
		}
		if (!r.ok)
			throw Object.assign(
				new Error(`fal.ai ${what} ${r.status}: ${text.slice(0, 300)}`),
				{ status: r.status },
			);
		try {
			return JSON.parse(text);
		} catch {
			throw Object.assign(
				new Error(`fal.ai ${what} returned non-JSON: ${text.slice(0, 120)}`),
				accepted ? { submitted: true } : {},
			);
		}
	};
	const type =
		path.extname(audio).toLowerCase() === ".wav" ? "audio/wav" : "audio/mp4";
	log(`uploading to fal.ai (${(fs.statSync(audio).size / 1e6).toFixed(1)} MB)`);
	const up = await call(
		"upload",
		"https://rest.alpha.fal.ai/storage/upload/initiate?storage_type=fal-cdn-v3",
		{
			method: "POST",
			body: JSON.stringify({
				content_type: type,
				file_name: path.basename(audio),
			}),
		},
	);
	const put = await fetch(up.upload_url, {
		method: "PUT",
		headers: { "content-type": type },
		body: await fs.openAsBlob(audio, { type }),
		signal,
	});
	if (!put.ok)
		throw new Error(
			`fal.ai upload ${put.status}: ${(await put.text()).slice(0, 300)}`,
		);
	const kt = hints(terms, 5)
		.filter((t) => t.length <= 50)
		.slice(0, 100);
	const job = await call("submit", `https://queue.fal.run/${FAL_MODEL}`, {
		method: "POST",
		body: JSON.stringify({
			audio_url: up.file_url,
			diarize: true,
			tag_audio_events: false,
			language_code: cfg.language || "en",
			...(kt.length ? { keyterms: kt } : {}),
		}),
	});
	log(`fal.ai job ${job.request_id} queued`);
	const cancel = () => {
		if (job.cancel_url)
			fetch(job.cancel_url, { method: "PUT", headers: auth }).catch(() => {});
	};
	signal?.addEventListener("abort", cancel, { once: true });
	if (signal?.aborted) cancel();
	// A read of the same job, tried again on a dropped connection, a 5xx, 408 or 429; never a new submission.
	const read = async (what, url) => {
		for (let attempt = 1; ; attempt++) {
			try {
				return await call(what, url);
			} catch (e) {
				const transient =
					!e.status || e.status >= 500 || e.status === 408 || e.status === 429;
				if (signal?.aborted || !transient || attempt >= 5) throw e;
				await waitFor(3000 * attempt, signal);
			}
		}
	};
	try {
		for (let i = 0; i < 1200; i++) {
			const st = await read("status", job.status_url);
			if (st.status === "COMPLETED") {
				const res = await read("result", job.response_url);
				return (res.words || [])
					.filter((w) => w.type === "word")
					.map((w) => ({
						text: w.text,
						start: w.start,
						end: w.end,
						speaker: w.speaker_id,
					}));
			}
			if (!["IN_QUEUE", "IN_PROGRESS"].includes(st.status))
				throw new Error(
					`fal.ai job ${job.request_id}: ${JSON.stringify(st).slice(0, 300)}`,
				);
			await waitFor(3000, signal);
		}
		cancel();
		throw new Error(`fal.ai job ${job.request_id} still running after an hour`);
	} catch (e) {
		// Abort and timeout errors (DOMException) have a read-only message: wrap rather than edit.
		const msg = String(e?.message ?? e);
		throw Object.assign(
			new Error(
				msg.includes(job.request_id)
					? msg
					: `${msg} (fal.ai job ${job.request_id})`,
				{ cause: e },
			),
			{ submitted: true, ...(e?.name ? { name: e.name } : {}) },
		);
	} finally {
		signal?.removeEventListener("abort", cancel);
	}
}

async function elevenlabs(audio, { key, terms, cfg, log, signal }) {
	const form = new FormData();
	form.append(
		"file",
		await fs.openAsBlob(audio, {
			type:
				path.extname(audio).toLowerCase() === ".wav"
					? "audio/wav"
					: "audio/mp4",
		}),
		path.basename(audio),
	);
	form.append("model_id", cfg.elevenlabsModel || "scribe_v2");
	form.append("diarize", "true");
	form.append("timestamps_granularity", "word");
	form.append("tag_audio_events", "false");
	form.append("language_code", cfg.language || "en");
	for (const t of hints(terms, 5)) form.append("keyterms", t);
	log(
		`uploading to ElevenLabs (${(fs.statSync(audio).size / 1e6).toFixed(1)} MB)`,
	);
	const r = await fetch("https://api.elevenlabs.io/v1/speech-to-text", {
		method: "POST",
		headers: { "xi-api-key": key },
		body: form,
		signal,
	});
	const text = await r.text();
	if (!r.ok) {
		const err = new Error(`ElevenLabs ${r.status}: ${text.slice(0, 300)}`);
		err.quota = isQuotaError(r.status, text);
		err.unavailable =
			[401, 402, 403, 429].includes(r.status) || r.status >= 500;
		throw err;
	}
	const res = JSON.parse(text);
	return (res.words || [])
		.filter((w) => w.type === "word")
		.map((w) => ({
			text: w.text,
			start: w.start,
			end: w.end,
			speaker: w.speaker_id,
		}));
}

async function assemblyai(audio, { key, terms, cfg, log, signal }) {
	const API = "https://api.assemblyai.com/v2";
	const call = async (method, url, body, type = "application/json") => {
		const r = await fetch(url, {
			method,
			headers: { authorization: key, "content-type": type },
			body,
			...(body instanceof fs.ReadStream ? { duplex: "half" } : {}),
			signal,
		});
		const text = await r.text();
		if (!r.ok)
			throw new Error(
				`AssemblyAI ${method} ${url.replace(API, "")} -> ${r.status}: ${text.slice(0, 300)}`,
			);
		return JSON.parse(text);
	};
	log(
		`uploading to AssemblyAI (${(fs.statSync(audio).size / 1e6).toFixed(1)} MB)`,
	);
	const { upload_url } = await call(
		"POST",
		`${API}/upload`,
		fs.createReadStream(audio),
		"application/octet-stream",
	);
	const kt = hints(terms, 6);
	const job = await call(
		"POST",
		`${API}/transcript`,
		JSON.stringify({
			audio_url: upload_url,
			speech_models: [
				cfg.assemblyaiModel || "universal-3-5-pro",
				"universal-2",
			],
			speaker_labels: true,
			language_code: cfg.language || "en",
			...(kt.length ? { keyterms_prompt: kt } : {}),
		}),
	);
	for (let i = 0; i < 720; i++) {
		const st = await call("GET", `${API}/transcript/${job.id}`);
		if (st.status === "completed")
			return (st.words || []).map((w) => ({
				text: w.text,
				start: w.start / 1000,
				end: w.end / 1000,
				speaker: w.speaker,
			}));
		if (st.status === "error") throw new Error(`AssemblyAI: ${st.error}`);
		await sleep(5000);
	}
	throw new Error(`AssemblyAI job ${job.id} still running after an hour`);
}

const IMPLS = { elevenlabs, assemblyai, cloudflare, fal };
export const LIVE_PROVIDERS = Object.keys(IMPLS);

const MODELS = {
	cloudflare: "whisper-large-v3-turbo",
	fal: "scribe_v2 (fal.ai)",
};

async function words(audio, cfg, { terms, log, retry = true, signal }) {
	const id = cfg.transcriber;
	const fn = IMPLS[id];
	if (!fn)
		throw new Error(`${PROVIDERS[id]?.name || id} has no word transcription`);
	// provider/model ride on the array without being enumerable, so the words compare and serialize as before.
	const done = (w, provider) =>
		Object.defineProperties(w, {
			provider: { value: provider, configurable: true },
			...(MODELS[provider]
				? { model: { value: MODELS[provider], configurable: true } }
				: {}),
		});
	// One retry: a dropped connection on a long upload is the usual failure.
	const withRetry = async (f) => {
		if (!retry) return f();
		try {
			return await f();
		} catch (e) {
			if (/\b4\d\d:/.test(e.message)) throw e; // a bad key or request (or no credits) fails the same way twice
			if (e.unavailable || e.submitted || id === "cloudflare") throw e;
			log(`${PROVIDERS[id].name} failed (${e.message}); retrying once`);
			await sleep(5000);
			return f();
		}
	};
	const request = { terms, cfg, log, signal };
	try {
		const auth =
			id === "cloudflare" ? await cloudflareAccess(cfg, signal) : null;
		const access = auth ?? { key: providerKey(cfg, id) };
		return done(
			await withRetry(() => fn(audio, { ...request, ...access })),
			id,
		);
	} catch (e) {
		if (
			id !== "elevenlabs" ||
			!(e.unavailable || e.message.startsWith("no ElevenLabs key:"))
		)
			throw e;
		signal?.throwIfAborted();
		const access = await cloudflareAccess(cfg, signal);
		if (access) {
			log(
				`ElevenLabs is ${e.quota ? "out of credits" : "unavailable"}. Using Cloudflare Whisper without speaker labels.`,
			);
			return done(
				await cloudflare(audio, { ...request, ...access }),
				"cloudflare",
			);
		}
		if (!e.quota || !providerKeyPresent(cfg, "fal")) throw e;
		log("ElevenLabs is out of credits. Using fal.ai.");
		return done(
			await fal(audio, { ...request, key: providerKey(cfg, "fal") }),
			"fal",
		);
	}
}

export async function transcribeWords(
	audio,
	cfg,
	{ terms = [], log = console.log, signal } = {},
) {
	if (cfg.transcriber === "none") return [];
	if (!LIVE_PROVIDERS.includes(cfg.transcriber))
		throw new Error(
			"Live word transcription is supported by ElevenLabs, AssemblyAI, Cloudflare and fal.ai only",
		);
	return words(audio, cfg, { terms, log, retry: false, signal });
}

// Writes transcript.srt next to the audio and returns its path.
export async function transcribe(
	audio,
	cfg,
	{ terms = [], projectName, log = console.log } = {},
) {
	const id = cfg.transcriber;
	if (id === "descript")
		return descript.transcribe(audio, {
			token: providerKey(cfg, id),
			projectName,
			log,
		});
	const w = await words(audio, cfg, { terms, log });
	if (!w.length) throw new Error(`${PROVIDERS[id].name} returned no words`);
	const out = path.join(path.dirname(audio), "transcript.srt");
	fs.writeFileSync(out, wordsToSrt(w));
	fs.writeFileSync(
		path.join(path.dirname(audio), "transcriber"),
		`${w.provider || id}\n`,
	);
	fs.rmSync(path.join(path.dirname(audio), "transcript.json"), { force: true });
	return out;
}

const norm = (t) => t.toLowerCase().replace(/[^a-z0-9']/g, "");

// A call recorded on two tracks (mic = the people at this Mac, call = the people on the call): each track is
// transcribed on its own (twice the minutes), so who is on which side comes from the track, not the voice.
// Without headphones the mic also hears the call: a mic word the call track has within a second is that echo
// and is dropped. Writes transcript.srt (mic voices numbered first) and transcript.json
// { split: true, mic: ["Speaker 1"], call: ["Speaker 2", ...] }.
export async function transcribeSplit(
	micAudio,
	callAudio,
	cfg,
	{ terms = [], log = console.log } = {},
) {
	const [mic, call] = await Promise.all([
		words(micAudio, cfg, { terms, log: (m) => log(`mic: ${m}`) }),
		words(callAudio, cfg, { terms, log: (m) => log(`call: ${m}`) }),
	]);
	if (!mic.length && !call.length)
		throw new Error(`${PROVIDERS[cfg.transcriber].name} returned no words`);
	const dir = path.dirname(micAudio);
	// The raw words, so the merge can be tuned again without paying for another transcription.
	fs.writeFileSync(path.join(dir, "words.json"), JSON.stringify({ mic, call }));
	const { srt, meta } = mergeSplit(mic, call);
	const out = path.join(dir, "transcript.srt");
	fs.writeFileSync(out, srt);
	fs.writeFileSync(
		path.join(dir, "transcript.json"),
		JSON.stringify(meta, null, 2),
	);
	fs.writeFileSync(
		path.join(dir, "transcriber"),
		`${[...new Set([mic.provider, call.provider].filter(Boolean))].join(" + ") || cfg.transcriber} (split tracks)\n`,
	);
	log(
		`transcribed the tracks apart: ${meta.mic.length} voice(s) at this Mac, ${meta.call.length} on the call${meta.echoDropped ? `, ${meta.echoDropped} echoed words dropped` : ""}`,
	);
	return out;
}

// Mic and call words -> one SRT (mic voices numbered first) and its transcript.json.
// Echo: without headphones the mic hears the call too, and the mic's transcript words it slightly differently,
// so matching text alone leaves copies. While someone on the call is talking (a call word within 0.4 s), a mic
// word is kept only when it is the mic's main voice (you) and does not repeat a call word said within 1.5 s.
export function mergeSplit(mic, call) {
	const heard = new Map();
	for (const w of call) {
		const k = norm(w.text);
		if (k) (heard.get(k) || heard.set(k, []).get(k)).push(w.start);
	}
	const repeats = (w) =>
		(heard.get(norm(w.text)) || []).some((t) => Math.abs(t - w.start) < 1.5);
	const callTimes = call
		.map((w) => [w.start - 0.4, (w.end ?? w.start) + 0.4])
		.sort((a, b) => a[0] - b[0]);
	const during = (w) => {
		const mid = (w.start + (w.end ?? w.start)) / 2;
		let lo = 0,
			hi = callTimes.length - 1;
		while (lo <= hi) {
			const m = (lo + hi) >> 1;
			if (callTimes[m][1] < mid) lo = m + 1;
			else if (callTimes[m][0] > mid) hi = m - 1;
			else return true;
		}
		return false;
	};
	const count = new Map();
	for (const w of mic) count.set(w.speaker, (count.get(w.speaker) || 0) + 1);
	const main = [...count].sort((a, b) => b[1] - a[1])[0]?.[0];
	const own = mic.filter(
		(w) => !repeats(w) && (!during(w) || w.speaker === main),
	);
	const tag = (list, side) =>
		list.map((w) => ({ ...w, speaker: `${side}:${w.speaker ?? 0}` }));
	const all = [...tag(own, "m"), ...tag(call, "c")].sort(
		(a, b) => a.start - b.start,
	);
	// Voices numbered busiest first on each side: Speaker 1 is the mic's main voice (you).
	const words = new Map();
	for (const w of all) words.set(w.speaker, (words.get(w.speaker) || 0) + 1);
	const busiest = (side) =>
		[...words]
			.filter(([k]) => k.startsWith(side))
			.sort((a, b) => b[1] - a[1])
			.map(([k]) => k);
	const micVoices = busiest("m:"),
		callVoices = busiest("c:");
	const order = [...micVoices, ...callVoices];
	const label = (i) => `Speaker ${i + 1}`;
	return {
		srt: wordsToSrt(all, order),
		meta: {
			split: true,
			mic: micVoices.map((_, i) => label(i)),
			call: callVoices.map((_, i) => label(micVoices.length + i)),
			words: Object.fromEntries(order.map((k, i) => [label(i), words.get(k)])),
			echoDropped: mic.length - own.length,
		},
	};
}
