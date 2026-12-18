import { Video } from "@cap/web-domain";
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
	capSecondsToLinkExpiry,
	capValidityToLinkExpiry,
	PLAYBACK_URL_EXPIRES_SECONDS,
	streamUrlValidity,
} from "@/lib/signed-url-validity";

const mocks = vi.hoisted(() => ({
	user: null as { id: string; email: string } | null,
	videoRow: null as Record<string, unknown> | null,
	spacePasswords: [] as { password: string | null }[],
	viewerGrant: null as { id: string } | null,
	hasMemberAccess: false,
	verifyPlainPassword: vi.fn(),
	setVerifiedPasswordCookie: vi.fn(),
	isPasswordAttemptLimited: vi.fn(),
	orgTombstoneAt: null as Date | null,
	deletingJob: null as { videoId: string } | null,
	updatedValues: null as Record<string, unknown> | null,
	revalidatePath: vi.fn(),
}));

vi.mock("server-only", () => ({}));
vi.mock("next/cache", () => ({ revalidatePath: mocks.revalidatePath }));
vi.mock("@cap/database/auth/session", () => ({
	getCurrentUser: async () => mocks.user,
}));
vi.mock("@cap/database/crypto", () => ({
	hashPassword: vi.fn(),
	verifyPassword: mocks.verifyPlainPassword,
}));
vi.mock("@cap/web-backend", () => ({
	collectPasswordHashes: ({
		videoPassword,
		spacePasswords,
	}: {
		videoPassword: string | null;
		spacePasswords: { password: string | null }[];
	}) => [
		...(videoPassword ? [videoPassword] : []),
		...spacePasswords
			.map((row) => row.password)
			.filter((value): value is string => Boolean(value)),
	],
}));
vi.mock("@/lib/password-attempt-limit", () => ({
	isPasswordAttemptLimited: mocks.isPasswordAttemptLimited,
}));
vi.mock("@/lib/password-cookie", () => ({
	setVerifiedPasswordCookie: mocks.setVerifiedPasswordCookie,
}));
vi.mock("@/lib/video-download-permissions", () => ({
	canUserDownloadVideo: async () => mocks.hasMemberAccess,
}));
vi.mock("@cap/database", () => {
	const makeSelect = () => ({
		from: (table: { _name?: string }) => {
			const tableName = table?._name;
			const resolveRows = () => {
				if (tableName === "space_videos") return mocks.spacePasswords;
				if (tableName === "video_viewer_grants")
					return mocks.viewerGrant ? [mocks.viewerGrant] : [];
				if (tableName === "organizations")
					return [{ tombstoneAt: mocks.orgTombstoneAt }];
				if (tableName === "video_processing_jobs")
					return mocks.deletingJob ? [mocks.deletingJob] : [];
				return mocks.videoRow ? [mocks.videoRow] : [];
			};
			const chain = {
				innerJoin: () => chain,
				where: () =>
					Object.assign(Promise.resolve(resolveRows()), {
						limit: () =>
							Object.assign(Promise.resolve(resolveRows()), {
								for: () => Promise.resolve(resolveRows()),
							}),
					}),
			};
			return chain;
		},
	});
	const baseDb = {
		select: makeSelect,
		update: () => ({
			set: (values: Record<string, unknown>) => {
				mocks.updatedValues = values;
				return {
					where: async () => [{ affectedRows: 1 }],
				};
			},
		}),
	};
	const dbObj = {
		...baseDb,
		transaction: async <T>(fn: (tx: typeof baseDb) => Promise<T>) => fn(baseDb),
	};
	return { db: () => dbObj };
});
vi.mock("@cap/database/schema", () => ({
	videos: {
		_name: "videos",
		id: "id",
		ownerId: "ownerId",
		orgId: "orgId",
		public: "public",
		archivedAt: "archivedAt",
		linkExpiresAt: "linkExpiresAt",
		linkExpiryAction: "linkExpiryAction",
		linkExpiredAt: "linkExpiredAt",
		updatedAt: "updatedAt",
	},
	spaces: { _name: "spaces", id: "id", password: "password" },
	spaceVideos: {
		_name: "space_videos",
		videoId: "videoId",
		spaceId: "spaceId",
	},
	videoViewerGrants: {
		_name: "video_viewer_grants",
		id: "id",
		videoId: "videoId",
		email: "email",
		revokedAt: "revokedAt",
	},
	organizations: {
		_name: "organizations",
		id: "id",
		tombstoneAt: "tombstoneAt",
	},
	videoProcessingJobs: {
		_name: "video_processing_jobs",
		videoId: "videoId",
		errorCode: "errorCode",
	},
}));

const { verifyVideoPassword } = await import("@/actions/videos/password");
const { setVideoLinkExpiry } = await import("@/actions/videos/link-expiry");

describe("signed URL TTL capping for expiring links", () => {
	const now = new Date("2026-12-17T18:00:00.000Z").getTime();

	it("caps non-owner playback and stream URLs to the remaining seconds until linkExpiresAt", () => {
		const fiveMinutesLater = new Date(now + 5 * 60 * 1000);
		const cappedPlayback = capValidityToLinkExpiry(
			{ expiresIn: PLAYBACK_URL_EXPIRES_SECONDS },
			{
				linkExpiresAt: fiveMinutesLater,
				linkExpiryAction: "private",
				viewerIsOwner: false,
			},
			now,
		);
		expect(cappedPlayback).toEqual({ expiresIn: 300 });

		const cappedStream = capValidityToLinkExpiry(
			streamUrlValidity(now),
			{
				linkExpiresAt: fiveMinutesLater,
				linkExpiryAction: "archive",
				viewerIsOwner: false,
			},
			now,
		);
		expect(cappedStream).toEqual({ expiresIn: 300 });
		expect(cappedStream?.signingDate).toBeUndefined();
	});

	it("refuses signing for non-owners without member access in the final sub-second window and past deadline", () => {
		const halfSecondLeft = new Date(now + 500);
		const past = new Date(now - 1000);
		for (const action of ["private", "archive", "delete"] as const) {
			for (const deadline of [halfSecondLeft, past]) {
				expect(
					capValidityToLinkExpiry(
						{ expiresIn: PLAYBACK_URL_EXPIRES_SECONDS },
						{
							linkExpiresAt: deadline,
							linkExpiryAction: action,
							viewerIsOwner: false,
						},
						now,
					),
				).toBeNull();
				expect(
					capSecondsToLinkExpiry(
						3600,
						{
							linkExpiresAt: deadline,
							linkExpiryAction: action,
							viewerIsOwner: false,
						},
						now,
					),
				).toBeNull();
			}
		}
		expect(
			capValidityToLinkExpiry(
				{ expiresIn: PLAYBACK_URL_EXPIRES_SECONDS },
				{
					linkExpiresAt: halfSecondLeft,
					linkExpiryAction: "delete",
					viewerIsOwner: false,
					viewerHasMemberAccess: true,
				},
				now,
			),
		).toBeNull();
	});

	it("preserves full TTL for owners and for explicit members on non-delete links", () => {
		const past = new Date(now - 1000);
		const halfSecondLeft = new Date(now + 500);
		expect(
			capValidityToLinkExpiry(
				{ expiresIn: PLAYBACK_URL_EXPIRES_SECONDS },
				{
					linkExpiresAt: past,
					linkExpiryAction: "delete",
					viewerIsOwner: true,
				},
				now,
			),
		).toEqual({ expiresIn: PLAYBACK_URL_EXPIRES_SECONDS });

		for (const action of ["private", "archive"] as const) {
			for (const deadline of [halfSecondLeft, past]) {
				expect(
					capValidityToLinkExpiry(
						{ expiresIn: PLAYBACK_URL_EXPIRES_SECONDS },
						{
							linkExpiresAt: deadline,
							linkExpiryAction: action,
							viewerIsOwner: false,
							viewerHasMemberAccess: true,
						},
						now,
					),
				).toEqual({ expiresIn: PLAYBACK_URL_EXPIRES_SECONDS });
			}
		}
	});
});

describe("verifyVideoPassword expiry oracle protection", () => {
	beforeEach(() => {
		mocks.user = null;
		mocks.spacePasswords = [];
		mocks.viewerGrant = null;
		mocks.hasMemberAccess = false;
		mocks.isPasswordAttemptLimited.mockReset().mockResolvedValue(false);
		mocks.verifyPlainPassword.mockReset().mockResolvedValue(true);
		mocks.setVerifiedPasswordCookie.mockReset().mockResolvedValue(undefined);
	});

	it("refuses password verification and mints no cookie for a video due for deletion", async () => {
		mocks.videoRow = {
			id: "cap-del",
			ownerId: "owner-1",
			public: true,
			password: "hashed-secret",
			linkExpiresAt: new Date(Date.now() - 60_000),
			linkExpiryAction: "delete",
			linkExpiredAt: null,
		};

		const result = await verifyVideoPassword(
			Video.VideoId.make("cap-del"),
			"correct-password",
		);

		expect(result).toEqual({
			success: false,
			error: "Failed to verify password",
		});
		expect(mocks.verifyPlainPassword).not.toHaveBeenCalled();
		expect(mocks.setVerifiedPasswordCookie).not.toHaveBeenCalled();
	});

	it("refuses anonymous password verification on an expired public link", async () => {
		mocks.videoRow = {
			id: "cap-exp",
			ownerId: "owner-1",
			public: true,
			password: "hashed-secret",
			linkExpiresAt: new Date(Date.now() - 60_000),
			linkExpiryAction: "private",
			linkExpiredAt: null,
		};

		const result = await verifyVideoPassword(
			Video.VideoId.make("cap-exp"),
			"correct-password",
		);

		expect(result).toEqual({
			success: false,
			error: "Failed to verify password",
		});
		expect(mocks.verifyPlainPassword).not.toHaveBeenCalled();
		expect(mocks.setVerifiedPasswordCookie).not.toHaveBeenCalled();
	});

	it("still allows a signed-in space member to verify a password after public link revocation", async () => {
		mocks.user = { id: "member-1", email: "member@example.com" };
		mocks.hasMemberAccess = true;
		mocks.videoRow = {
			id: "cap-member",
			ownerId: "owner-1",
			public: false,
			password: "hashed-secret",
			linkExpiresAt: null,
			linkExpiryAction: null,
			linkExpiredAt: new Date(Date.now() - 60_000),
		};

		const result = await verifyVideoPassword(
			Video.VideoId.make("cap-member"),
			"correct-password",
		);

		expect(result).toEqual({ success: true, value: "Password verified" });
		expect(mocks.setVerifiedPasswordCookie).toHaveBeenCalledWith(
			"hashed-secret",
		);
	});
});

describe("setVideoLinkExpiry race and input hardening", () => {
	beforeEach(() => {
		mocks.user = { id: "owner-1", email: "owner@example.com" };
		mocks.orgTombstoneAt = null;
		mocks.deletingJob = null;
		mocks.updatedValues = null;
		mocks.revalidatePath.mockReset();
		mocks.videoRow = {
			id: "cap-1",
			ownerId: "owner-1",
			orgId: "org-1",
			public: true,
			archivedAt: null,
			linkExpiresAt: null,
			linkExpiryAction: null,
		};
	});

	it("rejects malformed videoId or oversized expiresAt inputs before touching the database", async () => {
		const badId = await setVideoLinkExpiry({
			videoId: "../evil" as Video.VideoId,
			expiresAt: null,
			action: null,
		});
		expect(badId.success).toBe(false);

		const hugeDate = await setVideoLinkExpiry({
			videoId: Video.VideoId.make("cap-1"),
			expiresAt: "2".repeat(100),
			action: "private",
		});
		expect(hugeDate.success).toBe(false);
	});

	it("refuses mutation when a video-deleting job is already claimed in-flight", async () => {
		mocks.deletingJob = { videoId: "cap-1" };
		const result = await setVideoLinkExpiry({
			videoId: Video.VideoId.make("cap-1"),
			expiresAt: new Date(Date.now() + 3600_000).toISOString(),
			action: "private",
		});
		expect(result).toEqual({
			success: false,
			error: "This Cap has already expired and is scheduled for deletion.",
		});
		expect(mocks.updatedValues).toBeNull();
	});

	it("refuses mutation for a tombstoned organization or an already-archived private Cap", async () => {
		mocks.orgTombstoneAt = new Date();
		const tombstoned = await setVideoLinkExpiry({
			videoId: Video.VideoId.make("cap-1"),
			expiresAt: new Date(Date.now() + 3600_000).toISOString(),
			action: "delete",
		});
		expect(tombstoned).toEqual({ success: false, error: "Unauthorized" });

		mocks.orgTombstoneAt = null;
		mocks.videoRow = {
			...mocks.videoRow,
			public: false,
			archivedAt: new Date(),
		};
		const redundantArchive = await setVideoLinkExpiry({
			videoId: Video.VideoId.make("cap-1"),
			expiresAt: new Date(Date.now() + 3600_000).toISOString(),
			action: "archive",
		});
		expect(redundantArchive).toEqual({
			success: false,
			error: "This Cap is already archived and private.",
		});
	});
});
