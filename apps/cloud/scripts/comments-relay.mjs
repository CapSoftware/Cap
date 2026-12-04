import { execFile } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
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
const run = promisify(execFile);

export function validComment(comment) {
	if (typeof comment !== "object" || comment === null) return false;
	const { shareId, id, anchor, text, voice, workItem, project, contact } =
		comment;
	return (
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
	`[page comment ${comment.shareId}/${comment.id}]`;

function clock(seconds) {
	const whole = Math.round(seconds);
	return `${Math.floor(whole / 60)}:${String(whole % 60).padStart(2, "0")}`;
}

const indented = (text) => text.replace(/\n/g, "\n  ");

export function commentBody(comment, heard) {
	const lines = [
		`FROM ${comment.contact} (page comment, anchor ${comment.anchor}): ${comment.text ? indented(comment.text) : "(voice memo only)"}`,
	];
	if (heard) {
		const length = Number.isFinite(heard.seconds)
			? `, ${clock(Math.min(heard.seconds, MAX_SECONDS))}${heard.seconds > MAX_SECONDS ? ", first 2 minutes" : ""}`
			: "";
		lines.push(
			`Voice memo${length} (Whisper transcript): ${heard.text ? indented(heard.text) : "(no speech heard)"}`,
		);
	}
	lines.push(marker(comment));
	return lines.join("\n");
}

const projectArgs = (comment) =>
	comment.project ? ["--project", comment.project] : [];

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

function alreadyPosted(zm, comment) {
	const result = zm([
		"work",
		"comments",
		"--json",
		...projectArgs(comment),
		"--",
		comment.workItem,
	]);
	if (!result.ok) throw new Error(`zm work comments: ${result.output}`);
	const history = JSON.parse(result.output);
	if (!Array.isArray(history))
		throw new Error("zm work comments returned no list");
	return history.some(
		(entry) =>
			typeof entry?.body === "string" &&
			entry.body.endsWith(`\n${marker(comment)}`),
	);
}

// The memo goes through the recorder's Workers AI Whisper path (vendor/ux-walk,
// PR #59), cut to the 2 minutes the page allows so a longer upload is not
// relayed past that.
export async function whisper(bytes, contentType) {
	const dir = mkdtempSync(join(tmpdir(), "page-comment-"));
	try {
		const { ext, demuxer } = VOICE_TYPES[contentType];
		const input = join(dir, `memo.${ext}`);
		// The bytes are the recipient's: read them only as the declared format,
		// from this one file, so no playlist or other container can pull more in.
		const reader = ["-protocol_whitelist", "file", "-f", demuxer];
		const audio = join(dir, "memo.wav");
		writeFileSync(input, bytes);
		const probe = await run(
			"ffprobe",
			[
				"-v",
				"error",
				"-show_entries",
				"format=duration",
				"-of",
				"default=nw=1:nk=1",
				...reader,
				input,
			],
			{ timeout: 60_000 },
		).catch(() => ({ stdout: "" }));
		const seconds = Number.parseFloat(probe.stdout);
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
				String(MAX_SECONDS),
				"-vn",
				"-ac",
				"1",
				"-ar",
				"16000",
				audio,
			],
			{ timeout: 120_000 },
		);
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
			seconds: Number.isFinite(seconds) ? seconds : undefined,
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

export async function relayComments(
	api,
	zm,
	{ share, dryRun = false, log = console.log, transcribe = whisper } = {},
) {
	const query = new URLSearchParams({ state: "pending" });
	if (share) query.set("share", share);
	const summary = { recorded: 0, failed: 0, more: false };
	for (let page = 0; ; page += 1) {
		if (page === PAGE_LIMIT) {
			summary.more = true;
			break;
		}
		const { comments, more, next } = await api(`/api/v1/comments?${query}`);
		for (const comment of Array.isArray(comments) ? comments : []) {
			if (!validComment(comment)) {
				log("FAILED a comment the server returned is malformed; skipped");
				summary.failed += 1;
				continue;
			}
			await relayOne(api, zm, comment, { dryRun, log, summary, transcribe });
		}
		if (!more || typeof next !== "string" || next === query.get("after")) break;
		query.set("after", next);
	}
	return summary;
}

async function relayOne(
	api,
	zm,
	comment,
	{ dryRun, log, summary, transcribe },
) {
	const path = `/api/v1/comments/${comment.shareId}/${comment.id}`;
	const label = `comment ${comment.id} (share ${comment.shareId}, ${comment.workItem}, anchor ${comment.anchor})`;
	let posted;
	try {
		posted = alreadyPosted(zm, comment);
	} catch (error) {
		log(`FAILED ${label}: ${error.message}`);
		summary.failed += 1;
		return;
	}
	if (!posted) {
		let heard;
		if (comment.voice) {
			try {
				const bytes = new Uint8Array(await api(`${path}/voice`, { raw: true }));
				const sum = createHash("sha256").update(bytes).digest("hex");
				if (sum !== comment.voice.sha256)
					throw new Error("the voice memo does not match its checksum");
				heard = dryRun
					? { text: "(not transcribed in a dry run)" }
					: await transcribe(bytes, comment.voice.contentType);
			} catch (error) {
				log(`FAILED ${label}: voice memo: ${error.message}`);
				summary.failed += 1;
				return;
			}
		}
		const args = postArgs(comment, commentBody(comment, heard));
		if (dryRun) {
			log(`WOULD RUN zm ${args.map((arg) => JSON.stringify(arg)).join(" ")}`);
			return;
		}
		const result = zm(args);
		if (!result.ok) {
			log(`FAILED ${label}: zm work comment: ${result.output}`);
			summary.failed += 1;
			return;
		}
	} else if (dryRun) {
		log(`WOULD MARK ${label}: zm already holds this comment`);
		return;
	}
	try {
		await api(`${path}/recorded`, { method: "POST" });
		log(`RECORDED ${label}${posted ? " (zm already had it)" : ""}`);
		summary.recorded += 1;
	} catch (error) {
		log(
			`FAILED ${label}: zm has the comment but marking it recorded failed: ${error.message}`,
		);
		summary.failed += 1;
	}
}
