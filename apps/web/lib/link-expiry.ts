import type { Video } from "@cap/web-domain";

export const LINK_EXPIRY_ACTIONS = ["private", "archive", "delete"] as const;
export type LinkExpiryAction = Video.LinkExpiryAction;

export const MIN_LINK_EXPIRY_LEAD_MS = 60 * 1000;
export const MAX_LINK_EXPIRY_MS = 5 * 365 * 24 * 60 * 60 * 1000;
export const EXPIRY_URGENT_WINDOW_MS = 24 * 60 * 60 * 1000;

export type LinkExpiryPresetId = "1h" | "24h" | "7d" | "30d";

export interface LinkExpiryPreset {
	id: LinkExpiryPresetId;
	label: string;
	shortLabel: string;
	durationMs: number;
}

export const LINK_EXPIRY_PRESETS: readonly LinkExpiryPreset[] = [
	{
		id: "1h",
		label: "1 hour",
		shortLabel: "1h",
		durationMs: 60 * 60 * 1000,
	},
	{
		id: "24h",
		label: "1 day",
		shortLabel: "1d",
		durationMs: 24 * 60 * 60 * 1000,
	},
	{
		id: "7d",
		label: "7 days",
		shortLabel: "7d",
		durationMs: 7 * 24 * 60 * 60 * 1000,
	},
	{
		id: "30d",
		label: "30 days",
		shortLabel: "30d",
		durationMs: 30 * 24 * 60 * 60 * 1000,
	},
] as const;

export interface LinkExpiryActionMeta {
	id: LinkExpiryAction;
	label: string;
	shortVerb: string;
	sentenceVerb: string;
	description: string;
	danger?: boolean;
}

export const LINK_EXPIRY_ACTION_META: Record<
	LinkExpiryAction,
	LinkExpiryActionMeta
> = {
	private: {
		id: "private",
		label: "Make private",
		shortVerb: "Private",
		sentenceVerb: "Becomes private",
		description: "Turns off the public link. Stays in your library.",
	},
	archive: {
		id: "archive",
		label: "Archive",
		shortVerb: "Archives",
		sentenceVerb: "Archives",
		description: "Turns off the public link and moves this Cap to Archived.",
	},
	delete: {
		id: "delete",
		label: "Delete",
		shortVerb: "Deletes",
		sentenceVerb: "Permanently deletes",
		description: "Permanently deletes this Cap and its files.",
		danger: true,
	},
};

export function isLinkExpiryAction(value: unknown): value is LinkExpiryAction {
	return value === "private" || value === "archive" || value === "delete";
}

export function normalizeExpiryDate(
	value: Date | string | null | undefined,
): Date | null {
	if (!value) return null;
	const parsed = value instanceof Date ? value : new Date(value);
	return Number.isFinite(parsed.getTime()) ? parsed : null;
}

export function validateLinkExpiryInput(
	input: {
		expiresAt: Date | string | null;
		action: unknown;
	},
	now = new Date(),
):
	| { ok: true; expiresAt: Date; action: LinkExpiryAction }
	| { ok: false; error: string } {
	if (!isLinkExpiryAction(input.action)) {
		return { ok: false, error: "Choose what happens when the link expires." };
	}

	const parsed = normalizeExpiryDate(input.expiresAt);
	if (!parsed) {
		return { ok: false, error: "Choose a valid expiration date and time." };
	}

	const diffMs = parsed.getTime() - now.getTime();
	if (diffMs < MIN_LINK_EXPIRY_LEAD_MS) {
		return {
			ok: false,
			error: "Choose an expiration time at least 1 minute from now.",
		};
	}

	if (diffMs > MAX_LINK_EXPIRY_MS) {
		return {
			ok: false,
			error: "Expiration time must be within 5 years.",
		};
	}

	return { ok: true, expiresAt: parsed, action: input.action };
}

export function isExpiryDue(
	expiresAt: Date | string | null | undefined,
	now = new Date(),
): boolean {
	const parsed = normalizeExpiryDate(expiresAt);
	if (!parsed) return false;
	return parsed.getTime() <= now.getTime();
}

export function isExpiryUrgent(
	expiresAt: Date | string | null | undefined,
	now = new Date(),
): boolean {
	const parsed = normalizeExpiryDate(expiresAt);
	if (!parsed) return false;
	const remaining = parsed.getTime() - now.getTime();
	return remaining <= EXPIRY_URGENT_WINDOW_MS;
}

export function formatExpiryCountdown(
	expiresAt: Date | string,
	now = new Date(),
): string {
	const parsed = normalizeExpiryDate(expiresAt);
	if (!parsed) return "";
	const diffMs = parsed.getTime() - now.getTime();
	if (diffMs <= 0) return "now";

	const minute = 60 * 1000;
	const hour = 60 * minute;
	const day = 24 * hour;
	const week = 7 * day;
	const month = 30 * day;

	if (diffMs < minute) return "< 1m";
	if (diffMs < hour) return `${Math.ceil(diffMs / minute)}m`;
	if (diffMs < day) return `${Math.ceil(diffMs / hour)}h`;
	if (diffMs < 14 * day) return `${Math.ceil(diffMs / day)}d`;
	if (diffMs < 60 * day) return `${Math.round(diffMs / week)}w`;
	return `${Math.round(diffMs / month)}mo`;
}

export function formatExpiryCountdownLong(
	expiresAt: Date | string,
	now = new Date(),
): string {
	const parsed = normalizeExpiryDate(expiresAt);
	if (!parsed) return "";
	const diffMs = parsed.getTime() - now.getTime();
	if (diffMs <= 0) return "now";

	const minute = 60 * 1000;
	const hour = 60 * minute;
	const day = 24 * hour;
	const week = 7 * day;
	const month = 30 * day;

	if (diffMs < minute) return "in less than a minute";
	if (diffMs < hour) {
		const count = Math.ceil(diffMs / minute);
		return `in ${count} ${count === 1 ? "minute" : "minutes"}`;
	}
	if (diffMs < day) {
		const count = Math.ceil(diffMs / hour);
		return `in ${count} ${count === 1 ? "hour" : "hours"}`;
	}
	if (diffMs < 14 * day) {
		const count = Math.ceil(diffMs / day);
		return `in ${count} ${count === 1 ? "day" : "days"}`;
	}
	if (diffMs < 60 * day) {
		const count = Math.round(diffMs / week);
		return `in ${count} ${count === 1 ? "week" : "weeks"}`;
	}
	const count = Math.round(diffMs / month);
	return `in ${count} ${count === 1 ? "month" : "months"}`;
}

export function formatExpiryDateTime(
	date: Date | string,
	now = new Date(),
): string {
	const parsed = normalizeExpiryDate(date);
	if (!parsed) return "";
	const sameYear = parsed.getFullYear() === now.getFullYear();
	return new Intl.DateTimeFormat("en-US", {
		month: "short",
		day: "numeric",
		...(sameYear ? {} : { year: "numeric" }),
		hour: "numeric",
		minute: "2-digit",
	}).format(parsed);
}

export function formatExpiryBadge(
	expiresAt: Date | string | null | undefined,
	action: LinkExpiryAction | null | undefined,
	now = new Date(),
): string | null {
	const parsed = normalizeExpiryDate(expiresAt);
	if (!parsed || !action) return null;
	if (parsed.getTime() <= now.getTime()) {
		return action === "delete" ? "Deleting shortly" : "Expired";
	}
	const meta = LINK_EXPIRY_ACTION_META[action];
	return `${meta.shortVerb} in ${formatExpiryCountdown(parsed, now)}`;
}

export function formatExpiryTooltip(
	expiresAt: Date | string | null | undefined,
	action: LinkExpiryAction | null | undefined,
	now = new Date(),
): string | null {
	const parsed = normalizeExpiryDate(expiresAt);
	if (!parsed || !action) return null;
	if (parsed.getTime() <= now.getTime()) {
		return action === "delete"
			? "This Cap has expired and is scheduled for permanent deletion."
			: "This shareable link has expired.";
	}
	const meta = LINK_EXPIRY_ACTION_META[action];
	return `${meta.sentenceVerb} on ${formatExpiryDateTime(parsed, now)} (${formatExpiryCountdownLong(parsed, now)}).`;
}

export function toDateTimeLocalValue(date: Date): string {
	const pad = (value: number) => String(value).padStart(2, "0");
	return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}T${pad(date.getHours())}:${pad(date.getMinutes())}`;
}

export function parseDateTimeLocalValue(value: string): Date | null {
	if (!value.trim()) return null;
	const parsed = new Date(value);
	return Number.isFinite(parsed.getTime()) ? parsed : null;
}

export function matchPresetForDate(
	expiresAt: Date | string | null | undefined,
	now = new Date(),
): LinkExpiryPresetId | "custom" | null {
	const parsed = normalizeExpiryDate(expiresAt);
	if (!parsed) return null;
	const remaining = parsed.getTime() - now.getTime();
	if (remaining <= 0) return "custom";
	for (const preset of LINK_EXPIRY_PRESETS) {
		const tolerance = Math.max(5 * 60 * 1000, preset.durationMs * 0.03);
		if (Math.abs(remaining - preset.durationMs) <= tolerance) {
			return preset.id;
		}
	}
	return "custom";
}
