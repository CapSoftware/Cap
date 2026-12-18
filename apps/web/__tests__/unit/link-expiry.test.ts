import { Video } from "@cap/web-domain";
import { describe, expect, it } from "vitest";
import {
	formatExpiryBadge,
	formatExpiryCountdown,
	formatExpiryCountdownLong,
	formatExpiryTooltip,
	isExpiryDue,
	isExpiryUrgent,
	LINK_EXPIRY_PRESETS,
	MAX_LINK_EXPIRY_MS,
	matchPresetForDate,
	parseDateTimeLocalValue,
	toDateTimeLocalValue,
	validateLinkExpiryInput,
} from "@/lib/link-expiry";
import {
	isPublicShareVideoCandidateEligible,
	type PublicShareVideoCandidate,
} from "@/lib/public-share-video";

const BASE_NOW = new Date("2026-12-17T18:00:00.000Z");

describe("link-expiry helpers", () => {
	it("validates valid future expiry inputs for all actions", () => {
		const target = new Date(BASE_NOW.getTime() + 2 * 60 * 60 * 1000);

		for (const action of ["private", "archive", "delete"] as const) {
			const result = validateLinkExpiryInput(
				{ expiresAt: target.toISOString(), action },
				BASE_NOW,
			);
			expect(result.ok).toBe(true);
			if (result.ok) {
				expect(result.action).toBe(action);
				expect(result.expiresAt.getTime()).toBe(target.getTime());
			}
		}
	});

	it("rejects invalid actions, past timestamps, too-soon timestamps, and > 5 year dates", () => {
		const validDate = new Date(BASE_NOW.getTime() + 60 * 60 * 1000);
		expect(
			validateLinkExpiryInput(
				{ expiresAt: validDate, action: "nope" },
				BASE_NOW,
			).ok,
		).toBe(false);

		expect(
			validateLinkExpiryInput(
				{ expiresAt: "not-a-date", action: "private" },
				BASE_NOW,
			).ok,
		).toBe(false);

		expect(
			validateLinkExpiryInput(
				{
					expiresAt: new Date(BASE_NOW.getTime() - 1000),
					action: "private",
				},
				BASE_NOW,
			).ok,
		).toBe(false);

		expect(
			validateLinkExpiryInput(
				{
					expiresAt: new Date(BASE_NOW.getTime() + 30 * 1000),
					action: "archive",
				},
				BASE_NOW,
			).ok,
		).toBe(false);

		expect(
			validateLinkExpiryInput(
				{
					expiresAt: new Date(BASE_NOW.getTime() + MAX_LINK_EXPIRY_MS + 60_000),
					action: "delete",
				},
				BASE_NOW,
			).ok,
		).toBe(false);
	});

	it("formats short and long countdowns, badges, and tooltips", () => {
		const in45Min = new Date(BASE_NOW.getTime() + 45 * 60 * 1000);
		const in6Hours = new Date(BASE_NOW.getTime() + 6 * 60 * 60 * 1000);
		const in7Days = new Date(BASE_NOW.getTime() + 7 * 24 * 60 * 60 * 1000);
		const past = new Date(BASE_NOW.getTime() - 1000);

		expect(formatExpiryCountdown(in45Min, BASE_NOW)).toBe("45m");
		expect(formatExpiryCountdown(in6Hours, BASE_NOW)).toBe("6h");
		expect(formatExpiryCountdown(in7Days, BASE_NOW)).toBe("7d");
		expect(formatExpiryCountdownLong(in7Days, BASE_NOW)).toBe("in 7 days");

		expect(formatExpiryBadge(in7Days, "private", BASE_NOW)).toBe(
			"Private in 7d",
		);
		expect(formatExpiryBadge(in6Hours, "archive", BASE_NOW)).toBe(
			"Archives in 6h",
		);
		expect(formatExpiryBadge(in45Min, "delete", BASE_NOW)).toBe(
			"Deletes in 45m",
		);
		expect(formatExpiryBadge(past, "delete", BASE_NOW)).toBe(
			"Deleting shortly",
		);
		expect(formatExpiryBadge(past, "archive", BASE_NOW)).toBe("Expired");
		expect(formatExpiryBadge(null, "private", BASE_NOW)).toBeNull();

		expect(formatExpiryTooltip(in7Days, "archive", BASE_NOW)).toContain(
			"Archives on",
		);
		expect(formatExpiryTooltip(past, "delete", BASE_NOW)).toContain(
			"permanent deletion",
		);
	});

	it("detects due and urgent expirations", () => {
		const past = new Date(BASE_NOW.getTime() - 10_000);
		const in2Hours = new Date(BASE_NOW.getTime() + 2 * 60 * 60 * 1000);
		const in3Days = new Date(BASE_NOW.getTime() + 3 * 24 * 60 * 60 * 1000);

		expect(isExpiryDue(past, BASE_NOW)).toBe(true);
		expect(isExpiryDue(in2Hours, BASE_NOW)).toBe(false);
		expect(isExpiryUrgent(in2Hours, BASE_NOW)).toBe(true);
		expect(isExpiryUrgent(in3Days, BASE_NOW)).toBe(false);
	});

	it("matches presets within tolerance and falls back to custom", () => {
		for (const preset of LINK_EXPIRY_PRESETS) {
			const date = new Date(BASE_NOW.getTime() + preset.durationMs);
			expect(matchPresetForDate(date, BASE_NOW)).toBe(preset.id);
		}
		const custom = new Date(BASE_NOW.getTime() + 3 * 24 * 60 * 60 * 1000);
		expect(matchPresetForDate(custom, BASE_NOW)).toBe("custom");
	});

	it("round-trips datetime-local strings", () => {
		const source = new Date(2026, 11, 24, 15, 45, 0, 0);
		const formatted = toDateTimeLocalValue(source);
		expect(formatted).toBe("2026-12-24T15:45");
		const parsed = parseDateTimeLocalValue(formatted);
		expect(parsed?.getFullYear()).toBe(2026);
		expect(parsed?.getMonth()).toBe(11);
		expect(parsed?.getDate()).toBe(24);
		expect(parsed?.getHours()).toBe(15);
		expect(parsed?.getMinutes()).toBe(45);
	});

	it("blocks expired public share candidates for oEmbed and Slack unfurls", () => {
		const baseCandidate: PublicShareVideoCandidate = {
			id: Video.VideoId.make("video-1"),
			name: "Demo",
			ownerId: "owner-1",
			ownerName: "Owner",
			public: true,
			hasPassword: false,
			hasInheritedPassword: false,
			allowedEmailDomain: null,
			linkOpenToAnyone: false,
			isScreenshot: false,
			hasActiveUpload: false,
			sourceType: "desktopMP4",
			jobStatus: null,
			skipProcessing: null,
			width: 1920,
			height: 1080,
			duration: 42,
			linkExpiresAt: new Date(BASE_NOW.getTime() + 60_000),
		};

		expect(isPublicShareVideoCandidateEligible(baseCandidate, BASE_NOW)).toBe(
			true,
		);
		expect(
			isPublicShareVideoCandidateEligible(
				{
					...baseCandidate,
					linkExpiresAt: new Date(BASE_NOW.getTime() - 1000),
				},
				BASE_NOW,
			),
		).toBe(false);
	});
});
