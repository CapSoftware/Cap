import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { basename, join } from "node:path";
import type { RecordingMode } from "./deeplink";

export interface CapRecordingSummary {
	id: string;
	projectPath: string;
	title: string;
	mode: RecordingMode;
	shareLink: string | null;
	updatedAtMs: number;
	inProgress: boolean;
}

interface RawRecordingMeta {
	pretty_name?: unknown;
	sharing?: {
		id?: unknown;
		link?: unknown;
	} | null;
	upload?: {
		state?: unknown;
		pre_created_video?: {
			link?: unknown;
		} | null;
	} | null;
	segments?: unknown;
	recording?: unknown;
}

function extractShareLink(meta: RawRecordingMeta): string | null {
	const direct = meta.sharing?.link;
	if (typeof direct === "string" && /^https?:\/\//i.test(direct.trim())) {
		return direct.trim();
	}
	const preCreated = meta.upload?.pre_created_video?.link;
	if (
		typeof preCreated === "string" &&
		/^https?:\/\//i.test(preCreated.trim())
	) {
		return preCreated.trim();
	}
	return null;
}

function inferMode(meta: RawRecordingMeta): RecordingMode {
	if (Array.isArray(meta.segments)) {
		return "studio";
	}
	return "instant";
}

export function readRecordingSummary(
	projectPath: string,
): CapRecordingSummary | null {
	const metaPath = join(projectPath, "recording-meta.json");
	if (!existsSync(metaPath)) {
		return null;
	}

	try {
		const raw = readFileSync(metaPath, "utf8");
		const parsed = JSON.parse(raw) as RawRecordingMeta;
		if (!parsed || typeof parsed !== "object") {
			return null;
		}
		const stats = statSync(metaPath);
		const fallbackTitle = basename(projectPath, ".cap");
		const title =
			typeof parsed.pretty_name === "string" &&
			parsed.pretty_name.trim().length > 0
				? parsed.pretty_name.trim()
				: fallbackTitle;

		return {
			id: fallbackTitle,
			projectPath,
			title,
			mode: inferMode(parsed),
			shareLink: extractShareLink(parsed),
			updatedAtMs: stats.mtimeMs,
			inProgress: parsed.recording === true,
		};
	} catch {
		return null;
	}
}

export function scanRecordings(
	directories: string[],
	limit = 50,
): CapRecordingSummary[] {
	const results: CapRecordingSummary[] = [];
	const seenPaths = new Set<string>();

	for (const dir of directories) {
		if (!existsSync(dir)) {
			continue;
		}
		let entries: string[];
		try {
			entries = readdirSync(dir);
		} catch {
			continue;
		}
		for (const entry of entries) {
			if (!entry.endsWith(".cap")) {
				continue;
			}
			const fullPath = join(dir, entry);
			if (seenPaths.has(fullPath)) {
				continue;
			}
			seenPaths.add(fullPath);
			const summary = readRecordingSummary(fullPath);
			if (summary) {
				results.push(summary);
			}
		}
	}

	results.sort((a, b) => b.updatedAtMs - a.updatedAtMs);
	return results.slice(0, Math.max(0, limit));
}

export interface RecordingSnapshot {
	updatedAtByPath: Map<string, number>;
	shareLinkByPath: Map<string, string | null>;
}

export function captureRecordingSnapshot(
	directories: string[],
): RecordingSnapshot {
	const recordings = scanRecordings(directories, 200);
	const updatedAtByPath = new Map<string, number>();
	const shareLinkByPath = new Map<string, string | null>();
	for (const rec of recordings) {
		updatedAtByPath.set(rec.projectPath, rec.updatedAtMs);
		shareLinkByPath.set(rec.projectPath, rec.shareLink);
	}
	return { updatedAtByPath, shareLinkByPath };
}

export function findNewShareLinkSince(
	directories: string[],
	before: RecordingSnapshot,
	startedAtMs: number,
): string | null {
	const current = scanRecordings(directories, 30);
	for (const rec of current) {
		if (!rec.shareLink) {
			continue;
		}
		const previousLink = before.shareLinkByPath.get(rec.projectPath);
		const previousUpdatedAt = before.updatedAtByPath.get(rec.projectPath);
		const isBrandNewRecording = previousUpdatedAt === undefined;
		const linkJustAppeared =
			previousLink !== rec.shareLink && rec.updatedAtMs >= startedAtMs - 1000;
		const recentlyUpdated =
			previousUpdatedAt !== undefined &&
			rec.updatedAtMs > previousUpdatedAt &&
			rec.updatedAtMs >= startedAtMs - 1000;

		if (isBrandNewRecording || linkJustAppeared || recentlyUpdated) {
			return rec.shareLink;
		}
	}
	return null;
}

export interface WaitForShareLinkOptions {
	directories: string[];
	before: RecordingSnapshot;
	startedAtMs: number;
	timeoutMs?: number;
	pollIntervalMs?: number;
	readClipboard?: () => Promise<string | undefined>;
	initialClipboard?: string | undefined;
	isShareUrl?: (value: string) => boolean;
}

export async function waitForFinishedRecordingLink(
	options: WaitForShareLinkOptions,
): Promise<string | null> {
	const timeoutMs = options.timeoutMs ?? 8000;
	const pollIntervalMs = options.pollIntervalMs ?? 400;
	const deadline = Date.now() + timeoutMs;

	while (Date.now() <= deadline) {
		const fromDisk = findNewShareLinkSince(
			options.directories,
			options.before,
			options.startedAtMs,
		);
		if (fromDisk) {
			return fromDisk;
		}

		if (options.readClipboard && options.isShareUrl) {
			try {
				const clip = (await options.readClipboard())?.trim();
				if (
					clip &&
					clip !== options.initialClipboard?.trim() &&
					options.isShareUrl(clip)
				) {
					return clip;
				}
			} catch {
				// Ignore transient clipboard read errors while polling.
			}
		}

		if (Date.now() + pollIntervalMs > deadline) {
			break;
		}
		await new Promise((resolve) => setTimeout(resolve, pollIntervalMs));
	}

	return null;
}
