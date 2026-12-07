import { execFile } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";

const SHARE_ID = /^[a-f0-9-]{36}$/;
const COMMENT_ID = /^\d{13}-[a-f0-9]{16}$/;
const ANCHOR = /^[A-Za-z0-9][A-Za-z0-9 :#._/()-]{0,79}$/;
const WORK_ITEM =
	/^(?:[a-z][a-z0-9_-]{0,31}:)?[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/;
const PROJECT = /^[a-z0-9][a-z0-9_-]{0,31}(?:\/[a-z0-9][a-z0-9_-]{0,31})?$/;
const MAILBOX =
	/^(?:machine:[A-Za-z0-9][A-Za-z0-9._-]{0,63}|human:[A-Za-z0-9][A-Za-z0-9._-]{0,63}|[A-Za-z0-9][A-Za-z0-9._-]{0,63}\/[a-z0-9]{8})$/;
const REPORT_ID = /^\d{13}-[a-f0-9]{16}$/;
const SLUG = /^[a-z][a-z0-9]*(?:-[a-z0-9]+)*$/;
// biome-ignore lint/suspicious/noControlCharactersInRegex: refusing control characters is the point
const CONTROL = /[\u0000-\u001f\u007f-\u009f‪-‮⁦-⁩]/;
const VOICE_TYPES = {
	"audio/webm": { ext: "webm", demuxer: "matroska" },
	"audio/mp4": { ext: "m4a", demuxer: "mov" },
	"audio/ogg": { ext: "ogg", demuxer: "ogg" },
	"audio/aac": { ext: "aac", demuxer: "aac" },
	"audio/mpeg": { ext: "mp3", demuxer: "mp3" },
};
const MAX_SECONDS = 120;
const PAGE_LIMIT = 50;
const PERSON = /^human:[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/;
const PEOPLE_LIMIT = 8;
const LABEL_LIMIT = 300;
const TITLE_LIMIT = 240;
const PAGE_LABELS =
	/<script type="application\/json" id="comment-anchors">([\s\S]*?)<\/script>/;
const run = promisify(execFile);

export function validComment(comment) {
	if (typeof comment !== "object" || comment === null) return false;
	const { shareId, id, anchor, text, voice, workItem, project, contact } =
		comment;
	const space = comment.space ?? null;
	return (
		(space === null ||
			(typeof space === "string" && space.length <= 40 && SLUG.test(space))) &&
		typeof shareId === "string" &&
		SHARE_ID.test(shareId) &&
		typeof id === "string" &&
		COMMENT_ID.test(id) &&
		typeof anchor === "string" &&
		ANCHOR.test(anchor) &&
		(text === null || typeof text === "string") &&
		(voice === null ||
			(typeof voice === "object" &&
				Object.hasOwn(VOICE_TYPES, voice.contentType) &&
				Number.isSafeInteger(voice.size) &&
				typeof voice.sha256 === "string" &&
				/^[a-f0-9]{64}$/.test(voice.sha256))) &&
		(!!text || voice !== null) &&
		typeof workItem === "string" &&
		WORK_ITEM.test(workItem) &&
		(project === null ||
			(typeof project === "string" && PROJECT.test(project))) &&
		typeof contact === "string" &&
		!!contact.trim() &&
		contact.length <= 80 &&
		!CONTROL.test(contact)
	);
}

export const marker = (comment) =>
	comment.space
		? `[space comment ${comment.space}/${comment.id}]`
		: `[page comment ${comment.shareId}/${comment.id}]`;

// An agent or owner answers a relayed space comment with a zm work comment on
// the same item that starts with this; relayed comments start with FROM, so a
// reader cannot write one into their own comment.
export const replyPrefix = (comment) =>
	`REPLY [space comment ${comment.space}/${comment.id}]:`;

function clock(seconds) {
	const whole = Math.round(seconds);
	return `${Math.floor(whole / 60)}:${String(whole % 60).padStart(2, "0")}`;
}

const indented = (text) =>
	text.replace(/\r\n?|[\n\v\f\u0085\u2028\u2029]/g, "\n  ");

function voiceLine(heard) {
	if (heard.unreadable)
		return "Voice memo: could not be read, so not transcribed (kept on the server)";
	const length = Number.isFinite(heard.seconds)
		? `, ${clock(Math.min(heard.seconds, MAX_SECONDS))}${heard.seconds > MAX_SECONDS ? ", first 2 minutes" : ""}`
		: "";
	return `Voice memo${length} (Whisper transcript): ${heard.text ? indented(heard.text) : "(no speech heard)"}`;
}

export function commentBody(comment, heard) {
	const where = comment.space
		? `space ${comment.space} v${comment.version}, anchor ${comment.anchor}`
		: `page comment, anchor ${comment.anchor}`;
	const lines = [
		`FROM ${comment.contact} (${where}): ${comment.text ? indented(comment.text) : "(voice memo only)"}`,
	];
	if (heard) lines.push(voiceLine(heard));
	lines.push(marker(comment));
	return lines.join("\n");
}

const oneLine = (text, limit) => {
	const line = text
		.replace(new RegExp(CONTROL.source, "g"), " ")
		.replace(/\s+/g, " ")
		.trim();
	return line.length > limit ? `${line.slice(0, limit - 1).trimEnd()}…` : line;
};

const words = (text) => text.replace(/[-_]+/g, " ").trim();

const capital = (text) => text.charAt(0).toUpperCase() + text.slice(1);

export function anchorWords(anchor) {
	const colon = anchor.indexOf(":");
	if (colon < 1) return capital(words(anchor)) || anchor;
	const kind = capital(words(anchor.slice(0, colon)));
	const numbered = /^(.*)#(\d+)$/.exec(anchor.slice(colon + 1));
	if (!numbered) return `${kind}: ${words(anchor.slice(colon + 1))}`;
	const name = words(numbered[1]);
	return `${kind} ${numbered[2]}${name ? ` in ${name}` : ""}`;
}

// A page may name its anchors for the people told about its comments, as one
// JSON object in <script type="application/json" id="comment-anchors">.
export function pageLabels(html) {
	const found = PAGE_LABELS.exec(html);
	if (!found) return {};
	try {
		const labels = JSON.parse(found[1]);
		return typeof labels === "object" &&
			labels !== null &&
			!Array.isArray(labels)
			? labels
			: {};
	} catch {
		return {};
	}
}

export function parseNotify(item, people) {
	const to = String(people)
		.split(",")
		.map((name) => name.trim())
		.filter(Boolean);
	if (
		typeof item !== "string" ||
		!WORK_ITEM.test(item) ||
		!to.length ||
		to.length > PEOPLE_LIMIT ||
		new Set(to).size !== to.length ||
		!to.every((name) => PERSON.test(name))
	)
		throw new Error(
			`--notify-item is a zm work item id and --notify is 1 to ${PEOPLE_LIMIT} different people, as human:NAME,human:NAME.`,
		);
	return { workItem: item, to };
}

export function noticeText(comment, { title, label, heard } = {}) {
	const page = comment.space ? "review page" : "shared page";
	const named = typeof title === "string" ? oneLine(title, TITLE_LIMIT) : "";
	const about =
		(typeof label === "string" && oneLine(label, LABEL_LIMIT)) ||
		anchorWords(comment.anchor);
	const lines = [
		named
			? `Someone left a comment on the ${page} "${named}".`
			: `Someone left a comment on a ${page}.`,
		"",
		`From: ${comment.contact}`,
		`About: ${about}`,
		`They wrote: ${comment.text ? indented(comment.text) : "(voice memo only)"}`,
	];
	if (heard) lines.push(voiceLine(heard));
	return lines.join("\n");
}

const projectArgs = (target) =>
	target.project ? ["--project", target.project] : [];

export function postArgs(comment, body) {
	return [
		"work",
		"comment",
		...projectArgs(comment),
		"--",
		comment.workItem,
		body,
	];
}

export const requestId = (target, mark) =>
	`relay-${createHash("sha256")
		.update(JSON.stringify([target.mailbox, target.project ?? null, mark]))
		.digest("hex")
		.slice(0, 32)}`;

export function mailArgs(target, mark, body) {
	return [
		"send",
		...projectArgs(target),
		"--client-request-id",
		requestId(target, mark),
		"--",
		target.mailbox,
		body,
	];
}

export function noticeArgs(target, mark, body) {
	return [
		"send",
		...projectArgs(target),
		"--kind",
		"report",
		"--client-request-id",
		requestId(target, mark),
		"--",
		target.mailbox,
		body,
	];
}

function history(zm, target) {
	const result = zm([
		"work",
		"comments",
		"--json",
		...projectArgs(target),
		"--",
		target.workItem,
	]);
	if (!result.ok) throw new Error(`zm work comments: ${result.output}`);
	const entries = JSON.parse(result.output);
	if (!Array.isArray(entries))
		throw new Error("zm work comments returned no list");
	return entries;
}

const alreadyPosted = (zm, target, mark) =>
	history(zm, target).some(
		(entry) =>
			typeof entry?.body === "string" && entry.body.endsWith(`\n${mark}`),
	);

const machineOf = (author) =>
	typeof author === "string" ? author.split("/")[0] : "";

// The latest zm comment on the item that starts with the comment's reply
// prefix, written from one of the allowed zm machines, holds the reply. Only
// that item is read, so a reply cannot cross to another space's comment, and
// a reader's text, which an agent might be talked into echoing from elsewhere,
// counts only if it was posted from an allowed machine.
export function findReply(entries, comment, machines) {
	const prefix = replyPrefix(comment);
	let found;
	for (const entry of entries) {
		const body = typeof entry?.body === "string" ? entry.body : "";
		if (!body.startsWith(prefix)) continue;
		if (!machines.has(machineOf(entry.author))) continue;
		const text = body.slice(prefix.length).trim();
		if (text) found = text;
	}
	return found;
}

export async function relayReplies(
	api,
	zm,
	{ share, dryRun = false, log = console.log, machines } = {},
) {
	if (!(machines instanceof Set) || !machines.size)
		throw new Error("relayReplies needs the zm machines replies may come from");
	const summary = { addressed: 0, waiting: 0, failed: 0, more: false };
	const query = new URLSearchParams({ state: "recorded" });
	if (share) query.set("share", share);
	const items = new Map();
	for (let page = 0; ; page += 1) {
		if (page === PAGE_LIMIT) {
			summary.more = true;
			break;
		}
		const { items: comments, next } = await COMMENTS.page(api, query);
		for (const comment of comments) {
			if (!comment?.space) continue;
			if (!validComment(comment)) {
				log("FAILED a comment the server returned is malformed; skipped");
				summary.failed += 1;
				continue;
			}
			const label = COMMENTS.label(comment);
			const target = COMMENTS.target(comment);
			const key = JSON.stringify([target.workItem, target.project ?? null]);
			let entries = items.get(key);
			try {
				if (!entries) {
					entries = history(zm, target);
					items.set(key, entries);
				}
			} catch (error) {
				log(`FAILED ${label}: ${error.message}`);
				summary.failed += 1;
				continue;
			}
			const text = findReply(entries, comment, machines);
			if (!text) {
				summary.waiting += 1;
				continue;
			}
			if (dryRun) {
				log(`WOULD REPLY ${label}`);
				continue;
			}
			try {
				await api(`${COMMENTS.path(comment)}/reply`, {
					method: "POST",
					body: JSON.stringify({ text }),
				});
				log(`ADDRESSED ${label}`);
				summary.addressed += 1;
			} catch (error) {
				log(`FAILED ${label}: posting the reply: ${error.message}`);
				summary.failed += 1;
			}
		}
		if (!next) break;
		query.set("after", next);
	}
	return summary;
}

const MAIL_REPEAT = /client_request_id already used/;

// A work item takes the note as a comment, found again by its marker; a mailbox
// takes it as mail under a request id derived from the marker, which zm refuses
// to reuse, so a rerun after a lost mark never sends it twice.
function deliver(zm, target, mark, body) {
	if (target.workItem) {
		const result = zm(postArgs(target, body));
		return result.ok ? "sent" : `zm work comment: ${result.output}`;
	}
	const result = zm(mailArgs(target, mark, body));
	if (result.ok) return "sent";
	if (MAIL_REPEAT.test(result.output)) return "repeat";
	return `zm send: ${result.output}`;
}

const DATA_CHUNK = "data";

// The decoded length is the reliable one: Chrome's MediaRecorder writes WebM
// without a Duration element, so the container reports none.
export function wavSeconds(bytes) {
	const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
	const tag = (at) => String.fromCharCode(...bytes.subarray(at, at + 4));
	if (bytes.byteLength < 12 || tag(0) !== "RIFF" || tag(8) !== "WAVE")
		return undefined;
	let rate;
	let frame;
	for (let at = 12; at + 8 <= bytes.byteLength; ) {
		const size = view.getUint32(at + 4, true);
		if (tag(at) === "fmt " && size >= 16) {
			rate = view.getUint32(at + 12, true);
			frame = view.getUint16(at + 20, true);
		} else if (tag(at) === DATA_CHUNK && rate && frame) {
			const length = Math.min(size, bytes.byteLength - at - 8);
			return length / frame / rate;
		}
		at += 8 + size + (size % 2);
	}
	return undefined;
}

export async function decodeMemo(bytes, contentType, dir) {
	const { ext, demuxer } = VOICE_TYPES[contentType];
	const input = join(dir, `memo.${ext}`);
	// The bytes are the sender's: read them only as the declared format,
	// from this one file, so no playlist or other container can pull more in.
	const reader = ["-protocol_whitelist", "file", "-f", demuxer];
	const decoded = join(dir, "decoded.wav");
	const audio = join(dir, "memo.wav");
	const pcm = ["-vn", "-ac", "1", "-ar", "16000"];
	writeFileSync(input, bytes);
	const unreadable = (error) => {
		throw Object.assign(
			new Error(`ffmpeg could not read it: ${error.message}`),
			{
				unreadable: true,
			},
		);
	};
	await run(
		"ffmpeg",
		[
			"-v",
			"error",
			"-y",
			...reader,
			"-i",
			input,
			"-t",
			String(MAX_SECONDS + 1),
			...pcm,
			decoded,
		],
		{ timeout: 120_000 },
	).catch(unreadable);
	const seconds = wavSeconds(readFileSync(decoded));
	await run(
		"ffmpeg",
		[
			"-v",
			"error",
			"-y",
			"-protocol_whitelist",
			"file",
			"-f",
			"wav",
			"-i",
			decoded,
			"-t",
			String(MAX_SECONDS),
			...pcm,
			audio,
		],
		{ timeout: 120_000 },
	);
	return { audio, seconds };
}

// The memo goes through the recorder's Workers AI Whisper path (vendor/ux-walk,
// PR #59), cut to the 2 minutes the page allows so a longer upload is not
// relayed past that.
export async function whisper(bytes, contentType) {
	const dir = mkdtempSync(join(tmpdir(), "relayed-note-"));
	try {
		const { audio, seconds } = await decodeMemo(bytes, contentType, dir);
		const { providerKeyPresent, transcribeWords } = await import(
			"../../../vendor/ux-walk/src/transcribe.mjs"
		);
		const cfg = {
			transcriber: "cloudflare",
			language: "en",
			...(process.env.CLOUDFLARE_ACCOUNT_ID
				? { cloudflareAccountId: process.env.CLOUDFLARE_ACCOUNT_ID }
				: {}),
		};
		if (!providerKeyPresent(cfg))
			process.env.CLOUDFLARE_API_TOKEN = await wranglerToken();
		const words = await transcribeWords(audio, cfg, { log: () => {} });
		return {
			text: words
				.map((word) => word.text)
				.join(" ")
				.replace(/\s+([,.;:!?])/g, "$1")
				.trim(),
			seconds,
		};
	} finally {
		rmSync(dir, { recursive: true, force: true });
	}
}

// Without a Workers AI token (CLOUDFLARE_API_TOKEN or the recorder's
// ux-walk-cloudflare keychain item), the owner's Wrangler login carries ai:write.
async function wranglerToken() {
	const wrangler = fileURLToPath(
		new URL("../node_modules/.bin/wrangler", import.meta.url),
	);
	const { stdout } = await run(wrangler, ["auth", "token"], {
		timeout: 60_000,
	}).catch(() => {
		throw new Error(
			"no Workers AI token: set CLOUDFLARE_API_TOKEN or log in with npx wrangler login",
		);
	});
	const token = stdout.trim().split("\n").at(-1)?.trim();
	if (!token || /\s/.test(token))
		throw new Error("npx wrangler auth token printed no token");
	return token;
}

const COMMENTS = {
	noun: "comment",
	async page(api, query) {
		const { comments, more, next } = await api(`/api/v1/comments?${query}`);
		return {
			items: Array.isArray(comments) ? comments : [],
			next:
				more && typeof next === "string" && next !== query.get("after")
					? next
					: undefined,
			cursor: "after",
		};
	},
	load: async (_api, comment) => comment,
	valid: validComment,
	path: (comment) => `/api/v1/comments/${comment.shareId}/${comment.id}`,
	label: (comment) =>
		`comment ${comment.id} (${comment.space ? `space ${comment.space}` : `share ${comment.shareId}`}, ${comment.workItem}, anchor ${comment.anchor})`,
	target: (comment) => ({
		workItem: comment.workItem,
		project: comment.project,
	}),
	marker,
	body: commentBody,
};

export function validReport(report) {
	if (typeof report !== "object" || report === null) return false;
	const { id, site, origin, note, voice, relay, evidence } = report;
	const route = evidence?.route;
	return (
		typeof id === "string" &&
		REPORT_ID.test(id) &&
		typeof site === "string" &&
		!!site.trim() &&
		site.length <= 80 &&
		!CONTROL.test(site) &&
		typeof origin === "string" &&
		/^https?:\/\/[A-Za-z0-9.:[\]-]{1,253}$/.test(origin) &&
		typeof note === "string" &&
		(route === undefined ||
			route === null ||
			(typeof route === "string" && route.length <= 300)) &&
		(voice === null ||
			(typeof voice === "object" &&
				Object.hasOwn(VOICE_TYPES, voice.contentType) &&
				Number.isSafeInteger(voice.size) &&
				typeof voice.sha256 === "string" &&
				/^[a-f0-9]{64}$/.test(voice.sha256))) &&
		typeof relay === "object" &&
		relay !== null &&
		(relay.workItem === undefined ||
			(typeof relay.workItem === "string" && WORK_ITEM.test(relay.workItem))) &&
		(relay.mailbox === undefined ||
			(typeof relay.mailbox === "string" && MAILBOX.test(relay.mailbox))) &&
		(relay.workItem !== undefined || relay.mailbox !== undefined) &&
		(relay.project === undefined ||
			(typeof relay.project === "string" && PROJECT.test(relay.project)))
	);
}

export const reportMarker = (report) => `[feedback report ${report.id}]`;

export function reportBody(report, heard) {
	const route = (report.evidence?.route ?? "").replace(
		new RegExp(CONTROL.source, "g"),
		"",
	);
	const where = `${report.origin}${route}`;
	const note = report.note
		? indented(report.note)
		: report.voice
			? "(voice memo only)"
			: "(no note)";
	const lines = [`FROM ${report.site} (feedback report, ${where}): ${note}`];
	if (heard) lines.push(voiceLine(heard));
	const kept = ["screenshot", "rewind"].filter((part) => report[part]);
	if (kept.length)
		lines.push(
			`Kept on the server: ${kept.join(" and ")} (cap feedback pull ${report.id})`,
		);
	lines.push(reportMarker(report));
	return lines.join("\n");
}

// The site's work item comes first: a report goes to its mailbox only when the
// site names no work item.
export const reportTarget = (report) =>
	report.relay.workItem
		? { workItem: report.relay.workItem, project: report.relay.project }
		: { mailbox: report.relay.mailbox, project: report.relay.project };

const REPORTS = {
	noun: "feedback report",
	async page(api, query) {
		const { reports, cursor } = await api(`/api/v1/feedback?${query}`);
		return {
			items: Array.isArray(reports) ? reports : [],
			next:
				typeof cursor === "string" && cursor !== query.get("cursor")
					? cursor
					: undefined,
			cursor: "cursor",
		};
	},
	async load(api, summary) {
		if (typeof summary?.id !== "string" || !REPORT_ID.test(summary.id))
			return summary;
		return api(`/api/v1/feedback/${summary.id}`);
	},
	valid: validReport,
	path: (report) => `/api/v1/feedback/${report.id}`,
	label: (report) => {
		const target = reportTarget(report);
		return `feedback report ${report.id} (${report.site}, ${target.workItem ?? target.mailbox})`;
	},
	target: reportTarget,
	marker: reportMarker,
	body: reportBody,
};

async function relayAll(
	api,
	zm,
	kind,
	query,
	{ dryRun = false, log = console.log, transcribe = whisper, notice } = {},
) {
	const summary = { recorded: 0, failed: 0, more: false };
	for (let page = 0; ; page += 1) {
		if (page === PAGE_LIMIT) {
			summary.more = true;
			break;
		}
		const { items, next, cursor } = await kind.page(api, query);
		for (const listed of items) {
			let item;
			try {
				item = await kind.load(api, listed);
			} catch (error) {
				log(`FAILED a ${kind.noun} could not be read: ${error.message}`);
				summary.failed += 1;
				continue;
			}
			if (!kind.valid(item)) {
				log(`FAILED a ${kind.noun} the server returned is malformed; skipped`);
				summary.failed += 1;
				continue;
			}
			await relayOne(api, zm, kind, item, {
				dryRun,
				log,
				summary,
				transcribe,
				notice,
			});
		}
		if (!next) break;
		query.set(cursor, next);
	}
	return summary;
}

// What a notice says beyond the comment itself: the space's title and the
// page's own name for the anchor. Each is read once a run; when either cannot
// be read the notice goes out without it.
function noticeContext(api, log) {
	const spaces = new Map();
	const pages = new Map();
	const once = (cache, key, read) => {
		if (!cache.has(key))
			cache.set(
				key,
				read().catch((error) => {
					log(`NOTE ${key} could not be read for a notice: ${error.message}`);
					return undefined;
				}),
			);
		return cache.get(key);
	};
	return async (comment) => {
		if (!comment.space) return {};
		const path = `/api/v1/spaces/${encodeURIComponent(comment.space)}`;
		const space = await once(spaces, `space ${comment.space}`, () => api(path));
		const version = comment.version;
		const labels =
			Number.isSafeInteger(version) && version > 0
				? await once(pages, `space ${comment.space} v${version}`, async () =>
						pageLabels(
							new TextDecoder().decode(
								await api(`${path}/versions/${version}`, { raw: true }),
							),
						),
					)
				: undefined;
		return {
			title: space?.title,
			label:
				labels && Object.hasOwn(labels, comment.anchor)
					? labels[comment.anchor]
					: undefined,
		};
	};
}

export function relayComments(api, zm, { share, notify, ...options } = {}) {
	const query = new URLSearchParams({ state: "pending" });
	if (share) query.set("share", share);
	const context = notify && noticeContext(api, options.log ?? console.log);
	return relayAll(api, zm, COMMENTS, query, {
		...options,
		notice: notify && {
			people: (comment) =>
				comment.workItem === notify.workItem ? notify.to : [],
			text: async (comment, heard) =>
				noticeText(comment, { ...(await context(comment)), heard }),
		},
	});
}

export function relayFeedback(api, zm, options = {}) {
	return relayAll(
		api,
		zm,
		REPORTS,
		new URLSearchParams({ state: "pending" }),
		options,
	);
}

async function relayOne(
	api,
	zm,
	kind,
	item,
	{ dryRun, log, summary, transcribe, notice },
) {
	const path = kind.path(item);
	const label = kind.label(item);
	const target = kind.target(item);
	const mark = kind.marker(item);
	const people = notice?.people(item) ?? [];
	const command = (args) =>
		`WOULD RUN zm ${args.map((arg) => JSON.stringify(arg)).join(" ")}`;
	let posted = false;
	if (target.workItem)
		try {
			posted = alreadyPosted(zm, target, mark);
		} catch (error) {
			log(`FAILED ${label}: ${error.message}`);
			summary.failed += 1;
			return;
		}
	let heard;
	if (item.voice && (!posted || people.length)) {
		try {
			const bytes = new Uint8Array(await api(`${path}/voice`, { raw: true }));
			const sum = createHash("sha256").update(bytes).digest("hex");
			if (sum !== item.voice.sha256)
				throw new Error("the voice memo does not match its checksum");
			heard = dryRun
				? { text: "(not transcribed in a dry run)" }
				: await transcribe(bytes, item.voice.contentType).catch((error) => {
						if (!error?.unreadable) throw error;
						log(`NOTE ${label}: voice memo: ${error.message}`);
						return { unreadable: true };
					});
		} catch (error) {
			log(`FAILED ${label}: voice memo: ${error.message}`);
			summary.failed += 1;
			return;
		}
	}
	if (!posted) {
		const body = kind.body(item, heard);
		if (dryRun)
			log(
				command(
					target.workItem
						? postArgs(target, body)
						: mailArgs(target, mark, body),
				),
			);
		else {
			const outcome = deliver(zm, target, mark, body);
			if (outcome === "repeat") posted = true;
			else if (outcome !== "sent") {
				log(`FAILED ${label}: ${outcome}`);
				summary.failed += 1;
				return;
			}
		}
	} else if (dryRun)
		log(`WOULD MARK ${label}: zm already holds this ${kind.noun}`);
	if (people.length) {
		const text = await notice.text(item, heard);
		// Each person's notice has its own request id, which zm refuses to
		// reuse, so a rerun after one of them failed tells only who is missing.
		for (const mailbox of people) {
			const args = noticeArgs({ mailbox, project: target.project }, mark, text);
			if (dryRun) {
				log(command(args));
				continue;
			}
			const result = zm(args);
			if (!result.ok && !MAIL_REPEAT.test(result.output)) {
				log(
					`FAILED ${label}: zm has the ${kind.noun} but telling ${mailbox} failed: ${result.output}`,
				);
				summary.failed += 1;
				return;
			}
		}
	}
	if (dryRun) return;
	try {
		await api(`${path}/recorded`, { method: "POST" });
		log(`RECORDED ${label}${posted ? " (zm already had it)" : ""}`);
		summary.recorded += 1;
	} catch (error) {
		log(
			`FAILED ${label}: zm has the ${kind.noun} but marking it recorded failed: ${error.message}`,
		);
		summary.failed += 1;
	}
}
