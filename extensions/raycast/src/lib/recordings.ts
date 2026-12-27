import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { basename, join } from "node:path";
import type { RecordingMode } from "./deeplink";

export interface CapRecordingSummary {
	id: string;
	projectPath: string;
	title: string;
	mode: RecordingMode;
	shareLink: string | null;
	createdAtMs: number;
	updatedAtMs: number;
	inProgress: boolean;
	hasOutputVideo: boolean;
}

interface RawRecordingMeta {
	pretty_name?: unknown;
	sharing?: {
		id?: unknown;
		link?: unknown;
	} | null;
	segments?: unknown;
	display?: unknown;
	status?: {
		status?: unknown;
	} | null;
	recording?: unknown;
}

function extractShareLink(meta: RawRecordingMeta): string | null {
	const direct = meta.sharing?.link;
	if (typeof direct === "string" && /^https?:\/\//i.test(direct.trim())) {
		return direct.trim();
	}
	return null;
}

function inferMode(meta: RawRecordingMeta): RecordingMode {
	if (
		Array.isArray(meta.segments) ||
		(meta.display !== null &&
			typeof meta.display === "object" &&
			!Array.isArray(meta.display))
	) {
		return "studio";
	}
	return "instant";
}

function isRecordingInProgress(meta: RawRecordingMeta): boolean {
	if (meta.recording === true) {
		return true;
	}
	return (
		meta.status !== null &&
		typeof meta.status === "object" &&
		meta.status.status === "InProgress"
	);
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
		const metaStats = statSync(metaPath);
		const dirStats = statSync(projectPath);
		const createdAtMs =
			dirStats.birthtimeMs > 0
				? dirStats.birthtimeMs
				: metaStats.birthtimeMs > 0
					? metaStats.birthtimeMs
					: metaStats.mtimeMs;
		const fallbackTitle = basename(projectPath, ".cap");
		const title =
			typeof parsed.pretty_name === "string" &&
			parsed.pretty_name.trim().length > 0
				? parsed.pretty_name.trim()
				: fallbackTitle;
		const mode = inferMode(parsed);
		const inProgress = isRecordingInProgress(parsed);

		return {
			id: fallbackTitle,
			projectPath,
			title,
			mode,
			shareLink: inProgress ? null : extractShareLink(parsed),
			createdAtMs,
			updatedAtMs: metaStats.mtimeMs,
			inProgress,
			hasOutputVideo:
				mode === "instant" &&
				existsSync(join(projectPath, "content", "output.mp4")),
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

	results.sort(
		(a, b) => b.createdAtMs - a.createdAtMs || b.updatedAtMs - a.updatedAtMs,
	);
	if (!Number.isFinite(limit)) {
		return results;
	}
	return results.slice(0, Math.max(0, limit));
}

export interface RecordingSnapshot {
	updatedAtByPath: Map<string, number>;
	shareLinkByPath: Map<string, string | null>;
	inProgressByPath: Map<string, boolean>;
}

export function captureRecordingSnapshot(
	directories: string[],
): RecordingSnapshot {
	const recordings = scanRecordings(directories, Number.POSITIVE_INFINITY);
	const updatedAtByPath = new Map<string, number>();
	const shareLinkByPath = new Map<string, string | null>();
	const inProgressByPath = new Map<string, boolean>();
	for (const rec of recordings) {
		updatedAtByPath.set(rec.projectPath, rec.updatedAtMs);
		shareLinkByPath.set(rec.projectPath, rec.shareLink);
		inProgressByPath.set(rec.projectPath, rec.inProgress);
	}
	return { updatedAtByPath, shareLinkByPath, inProgressByPath };
}

function didRecordingFinish(
	rec: CapRecordingSummary,
	before: RecordingSnapshot,
	startedAtMs: number,
): boolean {
	if (rec.inProgress) {
		return false;
	}
	const wasInProgress = before.inProgressByPath.get(rec.projectPath) === true;
	if (wasInProgress) {
		return true;
	}
	const previousUpdatedAt = before.updatedAtByPath.get(rec.projectPath);
	return (
		previousUpdatedAt === undefined &&
		(rec.createdAtMs >= startedAtMs - 1000 ||
			rec.updatedAtMs >= startedAtMs - 1000)
	);
}

export function findNewShareLinkSince(
	directories: string[],
	before: RecordingSnapshot,
	startedAtMs: number,
): string | null {
	const current = scanRecordings(directories, Number.POSITIVE_INFINITY);
	const candidates: CapRecordingSummary[] = [];

	for (const rec of current) {
		if (!rec.shareLink || rec.inProgress) {
			continue;
		}
		const previousLink = before.shareLinkByPath.get(rec.projectPath);
		const previousUpdatedAt = before.updatedAtByPath.get(rec.projectPath);
		const wasInProgress = before.inProgressByPath.get(rec.projectPath) === true;
		const isBrandNewRecording =
			previousUpdatedAt === undefined &&
			(rec.createdAtMs >= startedAtMs - 1000 ||
				rec.updatedAtMs >= startedAtMs - 1000);
		const linkJustAppeared =
			previousUpdatedAt !== undefined &&
			previousLink !== rec.shareLink &&
			rec.updatedAtMs > previousUpdatedAt &&
			rec.updatedAtMs >= startedAtMs - 1000;

		if (wasInProgress || isBrandNewRecording || linkJustAppeared) {
			candidates.push(rec);
		}
	}

	candidates.sort((a, b) => b.updatedAtMs - a.updatedAtMs);
	return candidates[0]?.shareLink ?? null;
}

export function hasRecordingFinishedSince(
	directories: string[],
	before: RecordingSnapshot,
	startedAtMs: number,
): boolean {
	const current = scanRecordings(directories, Number.POSITIVE_INFINITY);
	return current.some((rec) => didRecordingFinish(rec, before, startedAtMs));
}

export type StopRecordingOutcome =
	| { status: "copied"; shareLink: string }
	| { status: "stopped" }
	| { status: "requested" };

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

export async function waitForStopOutcome(
	options: WaitForShareLinkOptions,
): Promise<StopRecordingOutcome> {
	const timeoutMs = options.timeoutMs ?? 30_000;
	const pollIntervalMs = options.pollIntervalMs ?? 400;
	const deadline = Date.now() + timeoutMs;
	const existingShareLinks = new Set<string>();
	for (const link of options.before.shareLinkByPath.values()) {
		if (link) {
			existingShareLinks.add(link);
		}
	}
	const initialClipboardTrimmed =
		typeof options.initialClipboard === "string"
			? options.initialClipboard.trim()
			: undefined;

	let sawRecordingFinish = false;

	while (Date.now() <= deadline) {
		const fromDisk = findNewShareLinkSince(
			options.directories,
			options.before,
			options.startedAtMs,
		);
		if (fromDisk) {
			return { status: "copied", shareLink: fromDisk };
		}

		if (
			!sawRecordingFinish &&
			hasRecordingFinishedSince(
				options.directories,
				options.before,
				options.startedAtMs,
			)
		) {
			sawRecordingFinish = true;
		}

		if (
			sawRecordingFinish &&
			initialClipboardTrimmed !== undefined &&
			options.readClipboard &&
			options.isShareUrl
		) {
			try {
				const clip = (await options.readClipboard())?.trim();
				if (
					clip &&
					clip !== initialClipboardTrimmed &&
					!existingShareLinks.has(clip) &&
					options.isShareUrl(clip)
				) {
					return { status: "copied", shareLink: clip };
				}
			} catch {}
		}

		if (Date.now() + pollIntervalMs > deadline) {
			break;
		}
		await new Promise((resolve) => setTimeout(resolve, pollIntervalMs));
	}

	return sawRecordingFinish ? { status: "stopped" } : { status: "requested" };
}

export async function waitForFinishedRecordingLink(
	options: WaitForShareLinkOptions,
): Promise<string | null> {
	const outcome = await waitForStopOutcome(options);
	return outcome.status === "copied" ? outcome.shareLink : null;
}
