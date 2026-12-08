import { nanoIdLong } from "@cap/database/helpers";
import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	admission: vi.fn(),
	charge: vi.fn(),
}));

vi.mock("@cap/database/crypto", () => ({
	encrypt: async (value: string) => `encrypted:${value}`,
}));
vi.mock("@/lib/developer-key-hash", () => ({
	hashKey: async (value: string) => `hash:${value}`,
}));
vi.mock("@/lib/infra-standing", () => ({
	getInfraUploadAdmission: mocks.admission,
}));

const {
	DEVELOPER_KEY_PREFIXES,
	developerKeyMode,
	developerVideoLadderCeiling,
	INFRA_TEST_VIDEO_LADDER_TIER,
	INFRA_TEST_VIDEO_LIFETIME_MS,
	INFRA_TEST_VIDEO_MAX_DURATION_SECONDS,
	INFRA_TEST_VIDEO_WINDOW_MS,
	INFRA_TEST_VIDEOS_PER_DAY,
	testVideoIsTooLong,
	testVideoTooLongMessage,
} = await import("@/lib/infra-test-mode");
const { DEVELOPER_KEY_PREFIX_LENGTH, mintDeveloperKeyPair } = await import(
	"@/lib/developer-keys"
);
const { admitDeveloperVideoUpload } = await import(
	"@/lib/developer-video-charge"
);
const { planDeveloperVideoEncode } = await import("@/lib/developer-video-plan");
const { infraAddCreditsHint } = await import("@/lib/infra-routes");

beforeEach(() => {
	mocks.admission.mockReset();
	mocks.admission.mockResolvedValue({ allowed: false });
});

describe("test mode limits", () => {
	it("keeps the agreed defaults", () => {
		expect(INFRA_TEST_VIDEOS_PER_DAY).toBe(10);
		expect(INFRA_TEST_VIDEO_WINDOW_MS).toBe(24 * 60 * 60 * 1000);
		expect(INFRA_TEST_VIDEO_LIFETIME_MS).toBe(24 * 60 * 60 * 1000);
		expect(INFRA_TEST_VIDEO_MAX_DURATION_SECONDS).toBe(120);
		expect(INFRA_TEST_VIDEO_LADDER_TIER).toBe("720p");
	});

	it("refuses only videos longer than two minutes", () => {
		expect(testVideoIsTooLong(120)).toBe(false);
		expect(testVideoIsTooLong(120.4)).toBe(false);
		expect(testVideoIsTooLong(121)).toBe(true);
		expect(testVideoIsTooLong(180)).toBe(true);
		expect(testVideoIsTooLong(null)).toBe(false);
		expect(testVideoIsTooLong(Number.NaN)).toBe(false);
		expect(testVideoTooLongMessage(180)).toContain("3:00");
	});
});

describe("key prefixes", () => {
	it("tells test keys from live keys by prefix", () => {
		expect(developerKeyMode("csk_test_abc")).toBe("test");
		expect(developerKeyMode("cpk_test_abc")).toBe("test");
		expect(developerKeyMode("csk_abc")).toBe("live");
		expect(developerKeyMode("cpk_abc")).toBe("live");
		expect(developerKeyMode("csk_testabc")).toBe("live");
	});

	it("never mints a live key that reads as a test key", () => {
		for (let i = 0; i < 5_000; i++) {
			const live = `${DEVELOPER_KEY_PREFIXES.live.secret}${nanoIdLong()}`;
			expect(developerKeyMode(live)).toBe("live");
		}
	});

	it("keeps the stored prefix within the column and in the right mode", async () => {
		for (const mode of ["live", "test"] as const) {
			const pair = await mintDeveloperKeyPair("app-1", mode);
			expect(
				pair.secretKey.startsWith(DEVELOPER_KEY_PREFIXES[mode].secret),
			).toBe(true);
			expect(
				pair.publicKey.startsWith(DEVELOPER_KEY_PREFIXES[mode].public),
			).toBe(true);
			expect(developerKeyMode(pair.secretKey)).toBe(mode);
			expect(developerKeyMode(pair.publicKey)).toBe(mode);
			for (const row of pair.rows) {
				expect(row.mode).toBe(mode);
				expect(row.keyPrefix.length).toBeLessThanOrEqual(
					DEVELOPER_KEY_PREFIX_LENGTH,
				);
				expect(row.keyHash).toMatch(/^hash:c[sp]k_/);
				expect(row.encryptedKey).toMatch(/^encrypted:c[sp]k_/);
			}
			expect(pair.rows.map((row) => row.keyType)).toEqual(["public", "secret"]);
		}
	});
});

describe("test video admission", () => {
	it("admits a test video without reading the credit balance", async () => {
		const admission = await admitDeveloperVideoUpload({
			appId: "app-1",
			videoId: "video-1",
			durationSeconds: 60,
			width: 1920,
			height: 1080,
			maxResolutionTier: "1080p",
			test: true,
		});

		expect(admission.allowed).toBe(true);
		expect(admission.requiredMicroCredits).toBe(0);
		expect(mocks.admission).not.toHaveBeenCalled();
	});

	it("still asks the balance for a live video", async () => {
		const admission = await admitDeveloperVideoUpload({
			appId: "app-1",
			videoId: "video-1",
			durationSeconds: 60,
			width: 1920,
			height: 1080,
			maxResolutionTier: "1080p",
		});

		expect(admission.allowed).toBe(false);
		expect(mocks.admission).toHaveBeenCalledTimes(1);
	});
});

describe("test video ladder", () => {
	it("tops out at 720p for a test video and leaves live videos alone", () => {
		const source = { width: 3840, height: 2160 };
		expect(
			planDeveloperVideoEncode(
				source,
				"2160p",
				developerVideoLadderCeiling({ test: true }),
			).ladderMaxTier,
		).toBe("720p");
		expect(
			planDeveloperVideoEncode(
				source,
				"2160p",
				developerVideoLadderCeiling({ test: false }),
			).ladderMaxTier,
		).toBe("2160p");
		expect(
			planDeveloperVideoEncode(
				{ width: 1920, height: 1080 },
				"1080p",
				developerVideoLadderCeiling({ test: true }),
			).mp4MaxDimension,
		).toBe(1280);
	});

	it("keeps a source below 720p at its own size", () => {
		expect(
			planDeveloperVideoEncode(
				{ width: 640, height: 360 },
				"1080p",
				developerVideoLadderCeiling({ test: true }),
			).ladderMaxTier,
		).toBe("720p");
	});
});

describe("the refusal for no credit", () => {
	it("names a test key, the billing page and Cap Pro", () => {
		const hint = infraAddCreditsHint("app-1");
		expect(hint).toContain("https://cap.so/dashboard/infra/app-1/billing");
		expect(hint).toContain("https://cap.so/dashboard/infra/app-1/keys");
		expect(hint).toContain("csk_test_");
		expect(hint).toContain("deleted after 24 hours");
		expect(hint).toContain("Cap Pro includes $5 of Infra credit every month");
		expect(hint).not.toContain("—");
	});
});
