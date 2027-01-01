import type { SQL } from "drizzle-orm";
import { MySqlDialect } from "drizzle-orm/mysql-core";
import { Context, Effect, Option } from "effect";
import { isValidElement, type ReactElement } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	select: vi.fn(),
	policy: vi.fn(),
	thumbnailUrl: vi.fn(),
	preconnect: vi.fn(),
	playbackUrl: vi.fn(),
	defaultStorage: true,
	userAgent: "",
	buildEnv: {
		NEXT_PUBLIC_WEB_URL: "https://cap.so",
		NEXT_PUBLIC_IS_CAP: undefined as string | undefined,
	},
	quota: vi.fn(),
	restrictedRedirect: vi.fn(),
	foreignRedirect: vi.fn(),
	user: vi.fn(),
	authenticated: false,
	ownerIsPro: false,
	sharedOrganizations: [] as {
		id: string;
		name: string;
		organizationId: string;
	}[],
	assemblyApiKey: undefined as string | undefined,
	transcribe: vi.fn(async () => ({ success: true, message: "" })),
	sharedSpaces: [] as Record<string, unknown>[],
	organizationDomains: {} as Record<
		string,
		{ customDomain: string; domainVerified: Date }
	>,
}));

vi.mock("@cap/database", () => ({ db: () => ({ select: mocks.select }) }));
vi.mock("@cap/database/auth/session", () => ({ getCurrentUser: mocks.user }));
vi.mock("@cap/env", () => ({
	buildEnv: mocks.buildEnv,
	serverEnv: () => ({
		CAP_AWS_BUCKET_URL: "https://media.example.com",
		ASSEMBLY_API_KEY: mocks.assemblyApiKey,
	}),
}));
vi.mock("@cap/ui", () => ({ Logo: () => null }));
vi.mock("@cap/utils", () => ({ userIsPro: () => mocks.ownerIsPro }));
vi.mock("@cap/web-backend", async () => ({
	Database: Context.GenericTag("ShareTestDatabase"),
	ImageUploads: Context.GenericTag("ShareTestImages"),
	Videos: Context.GenericTag("ShareTestVideos"),
	provideOptionalAuth: <A, E, R>(effect: Effect.Effect<A, E, R>) =>
		mocks.authenticated
			? Effect.provideService(Context.GenericTag("CurrentUser"), {
					id: "owner",
				})(effect)
			: effect,
	resolveEffectiveVideoRules: (
		await import("@cap/web-backend/src/Videos/EffectiveVideoRules")
	).resolveEffectiveVideoRules,
}));
vi.mock("@cap/web-backend/src/Videos/VideosPolicy", () => ({
	VideosPolicy: Context.GenericTag("ShareTestPolicy"),
}));
vi.mock("@/lib/server", () => ({
	runPromise: <A, E>(effect: Effect.Effect<A, E, unknown>) =>
		effect.pipe(
			Effect.provideService(Context.GenericTag("ShareTestPolicy"), {
				canViewLoaded: mocks.policy,
			}),
			Effect.provideService(Context.GenericTag("ShareTestDatabase"), {
				use: () => Effect.succeed([]),
			}),
			Effect.provideService(Context.GenericTag("ShareTestImages"), {
				resolveImageUrl: (url: string) => Effect.succeed(url),
			}),
			Effect.provideService(Context.GenericTag("ShareTestVideos"), {
				getThumbnailURL: mocks.thumbnailUrl,
			}),
			Effect.runPromise,
		),
}));
vi.mock("next/headers", () => ({
	headers: async () => new Headers({ "user-agent": mocks.userAgent }),
}));
vi.mock("next/navigation", () => ({
	notFound: () => {
		throw new Error("NOT_FOUND");
	},
	redirect: (url: string) => {
		throw new Error(`REDIRECT ${url}`);
	},
}));
vi.mock("@/lib/video-view-count", () => ({
	getVideoViewCount: async () => ({ count: 12 }),
}));
vi.mock("@/app/(org)/dashboard/dashboard-data", () => ({
	getDashboardSpacesData: async (_user: unknown, organizationId: string) => [
		{ id: `space-of-${organizationId}` },
	],
}));
vi.mock("@/lib/ai/provider", () => ({ isAiConfigured: () => false }));
vi.mock("@/lib/desktop-segments-recovery", () => ({
	completeDesktopSegmentsManifestAndQueue: vi.fn(),
}));
vi.mock("@/lib/Notification", () => ({ createNotification: async () => {} }));
vi.mock("@/lib/public-share-video", () => ({ getPublicShareVideo: vi.fn() }));
vi.mock("react-dom", async (importActual) => ({
	...(await importActual<typeof import("react-dom")>()),
	preconnect: mocks.preconnect,
}));
vi.mock("@/lib/share-playback", async (importActual) => ({
	canStartPlaybackInHtml: (
		await importActual<typeof import("@/lib/share-playback")>()
	).canStartPlaybackInHtml,
	getSharePlaybackSource: async (video: unknown) => {
		const url = (await mocks.playbackUrl(video)) as string | null;
		return url ? { url, defaultStorage: mocks.defaultStorage } : null;
	},
}));
vi.mock("@/lib/shareable-link-quota", () => ({
	isVideoOverShareableLinkLimit: mocks.quota,
}));
vi.mock("@/lib/share-web-url", () => ({
	resolveShareWebUrl: vi.fn(),
	resolveRestrictedShareRedirect: mocks.restrictedRedirect,
	resolveForeignShareRedirect: mocks.foreignRedirect,
}));
vi.mock("@/lib/transcribe", () => ({ transcribeVideo: mocks.transcribe }));
vi.mock("@/lib/video-download-permissions", async (importOriginal) => ({
	...(await importOriginal<
		typeof import("@/lib/video-download-permissions")
	>()),
	canUserDownloadVideo: async () => false,
}));
vi.mock("@/utils/flags", () => ({ isAiGenerationEnabled: async () => false }));
vi.mock("@/app/s/[videoId]/_components/PasswordGate", () => ({
	PasswordGate: () => null,
}));
vi.mock("@/app/s/[videoId]/_components/PendingRecordingShare", () => ({
	PendingRecordingShare: () => null,
}));
vi.mock("@/app/s/[videoId]/_components/ShareHeader", () => ({
	ShareHeader: () => null,
}));
vi.mock("@/app/s/[videoId]/Share", () => ({ Share: () => null }));

import { PasswordGate } from "@/app/s/[videoId]/_components/PasswordGate";
import ShareVideoPage from "@/app/s/[videoId]/page";

const createVideo = () => ({
	id: "video",
	name: "Recording",
	ownerId: "owner",
	owner: { id: "owner", image: null },
	orgId: "organization",
	public: true,
	password: null,
	source: { type: "desktopMP4" },
	isScreenshot: false,
	hasActiveUpload: false,
	activeUploadRawFileKey: null as string | null,
	organizationTombstoneAt: null as Date | null,
	metadata: null,
	videoSettings: {
		callToAction: { label: "Book a call", url: "https://example.com/" },
	} as {
		callToAction: { label: string; url: string };
		disableDownloads?: boolean;
	},
	orgSettings: null as { disableDownloads?: boolean } | null,
	transcriptionStatus: "COMPLETE",
	createdAt: new Date("2026-09-01T00:00:00.000Z"),
	updatedAt: new Date("2026-09-01T00:00:00.000Z"),
});

function arrangeRows(rows: ReturnType<typeof createVideo>[]) {
	mocks.select.mockImplementation((selection: Record<string, unknown>) => {
		const resultFor = (condition: SQL) => {
			if ("customDomain" in selection) {
				const [organizationId] = new MySqlDialect().sqlToQuery(
					condition,
				).params;
				const domain = mocks.organizationDomains[String(organizationId)];
				return domain ? [domain] : [];
			}
			if ("hasPassword" in selection && !("ownerId" in selection))
				return mocks.sharedSpaces;
			return "ownerId" in selection
				? rows
				: "organizationId" in selection && !("settings" in selection)
					? mocks.sharedOrganizations
					: [];
		};
		const query = {
			from: () => query,
			leftJoin: () => query,
			innerJoin: () => query,
			where: (condition: SQL) => {
				const result = Promise.resolve(resultFor(condition));
				return Object.assign(result, { limit: () => result });
			},
		};
		return query;
	});
}

const renderPage = (
	videoId = "video",
	searchParams: Record<string, string> = {},
) =>
	ShareVideoPage({
		params: Promise.resolve({ videoId }),
		searchParams: Promise.resolve(searchParams),
	});

async function renderAuthorizedContent() {
	const page = (await renderPage()) as ReactElement<{ children: unknown }>;
	const content = page.props.children;
	if (!isValidElement(content) || typeof content.type !== "function") {
		throw new Error("Expected authorized share content");
	}
	return (await (content.type as (props: unknown) => Promise<unknown>)(
		content.props,
	)) as ReactElement<{
		children: ReactElement<{
			header: ReactElement<{
				canDownload: boolean;
				hasEdits: boolean;
				spacesData: { id: string }[] | null;
			}>;
			initialPlaybackUrl?: Promise<string | null>;
			serverPlaybackUrl?: string | null;
			screenshotImageUrl?: string | null;
			data: {
				sharedOrganizations: unknown[];
				ownerIsOverShareLimit: boolean;
				callToAction: { label: string; url: string } | null;
				callToActionSource: string | null;
				workspaceCallToAction: { label: string; url: string } | null;
				orgSettings: Record<string, unknown> | null;
				transcriptionStatus: string | null;
				settings: { disableComments: boolean };
				hasInheritedPassword: boolean;
			};
		}>;
	}>;
}

describe("share page loading", () => {
	beforeEach(() => {
		mocks.policy.mockReturnValue(Effect.void);
		mocks.thumbnailUrl.mockReturnValue(
			Effect.succeed(Option.some("https://media.example.com/image.jpg")),
		);
		mocks.playbackUrl.mockResolvedValue("https://media.example.com/result.mp4");
		mocks.quota.mockResolvedValue(false);
		mocks.restrictedRedirect.mockResolvedValue(null);
		mocks.foreignRedirect.mockResolvedValue(null);
		mocks.defaultStorage = true;
		mocks.userAgent = "";
		mocks.buildEnv.NEXT_PUBLIC_IS_CAP = undefined;
		mocks.user.mockResolvedValue(null);
		mocks.authenticated = false;
		mocks.ownerIsPro = false;
		mocks.sharedOrganizations = [];
		mocks.sharedSpaces = [];
		mocks.organizationDomains = {};
		mocks.assemblyApiKey = undefined;
		arrangeRows([createVideo()]);
	});

	it("renders the private state for a restricted video on the main origin", async () => {
		mocks.policy.mockReturnValue(Effect.fail({ _tag: "PolicyDenied" }));
		const page = (await renderPage()) as ReactElement<{ videoId: string }>;
		expect(isValidElement(page)).toBe(true);
		expect(page.props.videoId).toBe(createVideo().id);
		expect(mocks.restrictedRedirect).toHaveBeenCalledOnce();
	});

	it("sends a restricted video on a custom domain to the main origin", async () => {
		mocks.policy.mockReturnValue(Effect.fail({ _tag: "PolicyDenied" }));
		mocks.restrictedRedirect.mockResolvedValue("https://cap.so/s/video");
		await expect(renderPage()).rejects.toThrow(
			"REDIRECT https://cap.so/s/video",
		);
		expect(mocks.playbackUrl).not.toHaveBeenCalled();
	});

	it("keeps password gates on the custom domain", async () => {
		mocks.policy.mockReturnValue(
			Effect.fail({ _tag: "VerifyVideoPasswordError" }),
		);
		mocks.restrictedRedirect.mockResolvedValue("https://cap.so/s/video");
		const page = (await renderPage()) as ReactElement;
		expect(page.type).toBe(PasswordGate);
		expect(mocks.restrictedRedirect).not.toHaveBeenCalled();
	});

	it("sends another organization's video on a custom domain to the main origin", async () => {
		mocks.foreignRedirect.mockResolvedValue("https://cap.so/s/video");
		await expect(renderPage()).rejects.toThrow(
			"REDIRECT https://cap.so/s/video",
		);
		expect(mocks.foreignRedirect).toHaveBeenCalledWith(
			expect.any(Headers),
			"video",
			{},
		);
		expect(mocks.select).not.toHaveBeenCalled();
		expect(mocks.playbackUrl).not.toHaveBeenCalled();
	});

	it("sends the owner landing after a recording on a custom domain to the main origin", async () => {
		const videoId = "abcdefghjkmnpqr";
		mocks.restrictedRedirect.mockResolvedValue(
			`https://cap.so/s/${videoId}?recordingStopped=1`,
		);
		await expect(
			renderPage(videoId, { recordingStopped: "1" }),
		).rejects.toThrow(
			`REDIRECT https://cap.so/s/${videoId}?recordingStopped=1`,
		);
		expect(mocks.restrictedRedirect).toHaveBeenCalledWith(
			expect.any(Headers),
			videoId,
			{ recordingStopped: "1" },
		);
		expect(mocks.select).not.toHaveBeenCalled();
	});

	it("keeps the owner landing after a recording on the main origin", async () => {
		const videoId = "abcdefghjkmnpqr";
		await renderPage(videoId, { recordingStopped: "1" });
		expect(mocks.restrictedRedirect).toHaveBeenCalledOnce();
		expect(mocks.select).toHaveBeenCalled();
	});

	it("offers the owner the spaces of the video's organization", async () => {
		mocks.user.mockResolvedValue({
			id: "owner",
			activeOrganizationId: "other-organization",
		});
		const content = await renderAuthorizedContent();
		expect(content.props.children.props.header.props.spacesData).toEqual([
			{ id: "space-of-organization" },
		]);
	});

	it("does not look up the host for authorized videos", async () => {
		await renderAuthorizedContent();
		expect(mocks.restrictedRedirect).not.toHaveBeenCalled();
	});

	it.each([false, true])(
		"serves a saved call to action only when the owner has Pro: %s",
		async (ownerIsPro) => {
			mocks.ownerIsPro = ownerIsPro;
			const content = await renderAuthorizedContent();
			const callToAction = content.props.children.props.data.callToAction;
			if (ownerIsPro) {
				expect(callToAction).toMatchObject(
					createVideo().videoSettings.callToAction,
				);
			} else {
				expect(callToAction).toBeNull();
			}
		},
	);

	describe("workspace call to action", () => {
		const workspaceDefault = {
			label: "Talk to sales",
			url: "https://example.com/sales",
			enabledAt: "2026-10-01T00:00:00.000Z",
		};
		const arrangeWorkspaceVideo = (
			videoSettings: Record<string, unknown>,
			createdAt: string,
			includeExisting = false,
		) =>
			arrangeRows([
				{
					...createVideo(),
					videoSettings: videoSettings as ReturnType<
						typeof createVideo
					>["videoSettings"],
					orgSettings: {
						disableDownloads: false,
						defaultCallToAction: { ...workspaceDefault, includeExisting },
					} as ReturnType<typeof createVideo>["orgSettings"],
					createdAt: new Date(createdAt),
				},
			]);

		beforeEach(() => {
			mocks.ownerIsPro = true;
		});

		it("shows the default on a video made after it was set, without another query", async () => {
			arrangeWorkspaceVideo({}, "2026-10-02T00:00:00.000Z");
			const content = await renderAuthorizedContent();
			const data = content.props.children.props.data;
			expect(data.callToAction).toMatchObject({
				label: "Talk to sales",
				url: "https://example.com/sales",
			});
			expect(data.orgSettings).toEqual({ disableDownloads: false });
			expect(data.callToActionSource).toBeNull();
			expect(data.workspaceCallToAction).toBeNull();
			expect(mocks.select).toHaveBeenCalledTimes(3);
		});

		it("leaves older videos alone unless the default covers existing videos", async () => {
			arrangeWorkspaceVideo({}, "2026-09-01T00:00:00.000Z");
			let content = await renderAuthorizedContent();
			expect(content.props.children.props.data.callToAction).toBeNull();

			arrangeWorkspaceVideo({}, "2026-09-01T00:00:00.000Z", true);
			content = await renderAuthorizedContent();
			expect(content.props.children.props.data.callToAction).toMatchObject({
				label: "Talk to sales",
			});
		});

		it("lets a video's own call to action or opt-out win", async () => {
			arrangeWorkspaceVideo(
				{ callToAction: { label: "Mine", url: "https://example.com/" } },
				"2026-10-02T00:00:00.000Z",
			);
			let content = await renderAuthorizedContent();
			expect(content.props.children.props.data.callToAction).toMatchObject({
				label: "Mine",
			});

			arrangeWorkspaceVideo(
				{ callToAction: false },
				"2026-10-02T00:00:00.000Z",
				true,
			);
			content = await renderAuthorizedContent();
			expect(content.props.children.props.data.callToAction).toBeNull();
		});

		it("does not serve the default when the owner is not on Pro", async () => {
			mocks.ownerIsPro = false;
			arrangeWorkspaceVideo({}, "2026-10-02T00:00:00.000Z");
			const content = await renderAuthorizedContent();
			expect(content.props.children.props.data.callToAction).toBeNull();
		});

		it("tells only the owner where the call to action comes from", async () => {
			mocks.user.mockResolvedValue({
				id: "owner",
				activeOrganizationId: "organization",
			});
			arrangeWorkspaceVideo(
				{ callToAction: false },
				"2026-10-02T00:00:00.000Z",
			);
			const content = await renderAuthorizedContent();
			const data = content.props.children.props.data;
			expect(data.callToAction).toBeNull();
			expect(data.callToActionSource).toBe("off");
			expect(data.workspaceCallToAction).toMatchObject({
				label: "Talk to sales",
			});
		});
	});

	it.each([
		{
			viewerId: "owner",
			videoOrganizationDomain: "videos.team.test",
			expected: "videos.team.test",
		},
		{ viewerId: "owner", videoOrganizationDomain: null, expected: null },
		{
			viewerId: "viewer",
			videoOrganizationDomain: "videos.team.test",
			expected: null,
		},
	])(
		"gives only the owner the custom domain of the video's organization: %j",
		async ({ viewerId, videoOrganizationDomain, expected }) => {
			mocks.user.mockResolvedValue({
				id: viewerId,
				activeOrganizationId: "other-organization",
			});
			mocks.organizationDomains = {
				"other-organization": {
					customDomain: "videos.other-team.test",
					domainVerified: new Date(),
				},
			};
			if (videoOrganizationDomain) {
				mocks.organizationDomains.organization = {
					customDomain: videoOrganizationDomain,
					domainVerified: new Date(),
				};
			}
			const content = await renderAuthorizedContent();
			expect(content.props.children.props).toMatchObject({
				customDomain: expected,
				domainVerified: expected !== null,
			});
		},
	);

	it("reuses the organization sharing query for the header and video data", async () => {
		mocks.sharedOrganizations = [
			{ id: "shared", organizationId: "shared", name: "Shared team" },
		];
		mocks.user.mockResolvedValue({ id: "owner" });
		const content = await renderAuthorizedContent();
		expect(content.props.children.props.data.sharedOrganizations).toEqual([
			{ id: "shared", name: "Shared team" },
		]);
		const sharingQueries = mocks.select.mock.calls.filter(
			([selection]) =>
				"organizationId" in selection && !("settings" in selection),
		);
		expect(sharingQueries).toHaveLength(1);
	});

	it.each([
		["the owner", "owner", true],
		["a member", "member", false],
		["another viewer", "viewer", false],
		["a signed out viewer", null, false],
	])("loads sharing details only for the owner: %s", async (_, id, shown) => {
		mocks.user.mockResolvedValue(
			id ? { id, activeOrganizationId: "organization" } : null,
		);
		mocks.sharedOrganizations = [
			{ id: "org-id", organizationId: "org-id", name: "Org name" },
		];
		mocks.sharedSpaces = [
			{
				id: "space-id",
				name: "Space name",
				organizationId: "space-org-id",
				settings: { disableComments: true },
				hasPassword: true,
			},
		];
		const { header, data } = (await renderAuthorizedContent()).props.children
			.props;
		// A member's own way back to the library has its own membership check.
		const received = JSON.stringify([
			{ ...header.props, dashboardDestination: null },
			data,
		]);
		for (const detail of [
			"org-id",
			"Org name",
			"space-id",
			"Space name",
			"space-org-id",
		])
			expect(received.includes(detail), detail).toBe(shown);
		expect(data.settings.disableComments).toBe(true);
		expect(data.hasInheritedPassword).toBe(true);
	});

	it("transcribes a skipped Cap once transcripts are back on, not before", async () => {
		mocks.assemblyApiKey = "synthetic";
		mocks.sharedSpaces = [
			{
				id: "space",
				name: "Space",
				organizationId: "organization",
				settings: { disableTranscript: true },
				hasPassword: false,
			},
		];
		arrangeRows([{ ...createVideo(), transcriptionStatus: "SKIPPED" }]);
		const off = await renderAuthorizedContent();
		expect(off.props.children.props.data.transcriptionStatus).toBe("SKIPPED");
		expect(mocks.transcribe).not.toHaveBeenCalled();

		mocks.sharedSpaces = [];
		arrangeRows([{ ...createVideo(), transcriptionStatus: "SKIPPED" }]);
		const on = await renderAuthorizedContent();
		expect(on.props.children.props.data.transcriptionStatus).toBe("PROCESSING");
		expect(mocks.transcribe.mock.calls).toEqual([
			[
				expect.anything(),
				expect.anything(),
				expect.anything(),
				{ reopenSkipped: true },
			],
		]);
	});

	it("does not expose videos belonging to a deleted organization", async () => {
		arrangeRows([{ ...createVideo(), organizationTombstoneAt: new Date() }]);
		await expect(renderPage()).rejects.toThrow("NOT_FOUND");
		expect(mocks.playbackUrl).not.toHaveBeenCalled();
	});

	it("loads ordinary recordings once and authorizes the exact loaded row", async () => {
		await renderPage();
		expect(mocks.select).toHaveBeenCalledOnce();
		expect(mocks.policy).toHaveBeenCalledExactlyOnceWith(
			createVideo(),
			Option.none(),
		);
	});

	it("loads an active edit once and authorizes the current row", async () => {
		const video = {
			...createVideo(),
			hasActiveUpload: true,
			activeUploadRawFileKey: "owner/video/source/original.mp4",
		};
		arrangeRows([video]);
		await renderPage();
		expect(mocks.select).toHaveBeenCalledOnce();
		expect(mocks.policy).toHaveBeenCalledExactlyOnceWith(video, Option.none());
	});

	it.each([null, "owner/video/source/original.mp4"])(
		"does not sign playback URLs before authorization succeeds with upload %s",
		async (activeUploadRawFileKey) => {
			arrangeRows([
				{
					...createVideo(),
					hasActiveUpload: Boolean(activeUploadRawFileKey),
					activeUploadRawFileKey,
				},
			]);
			mocks.policy.mockReturnValue(Effect.fail({ _tag: "PolicyDenied" }));
			await renderPage();
			expect(mocks.playbackUrl).not.toHaveBeenCalled();
		},
	);

	it.each([null, "owner/video/source/original.mp4"])(
		"keeps password-protected videos behind the password gate with upload %s",
		async (activeUploadRawFileKey) => {
			arrangeRows([
				{
					...createVideo(),
					hasActiveUpload: Boolean(activeUploadRawFileKey),
					activeUploadRawFileKey,
				},
			]);
			mocks.policy.mockReturnValue(
				Effect.fail({ _tag: "VerifyVideoPasswordError" }),
			);
			const page = (await renderPage()) as ReactElement<{ videoId: string }>;
			expect(page.type).toBe(PasswordGate);
			expect(page.props.videoId).toBe(createVideo().id);
			expect(mocks.playbackUrl).not.toHaveBeenCalled();
		},
	);

	it("streams the authorized MP4 URL without waiting for signing to finish", async () => {
		mocks.playbackUrl.mockReturnValue(new Promise(() => {}));
		const content = await renderAuthorizedContent();
		expect(content.props.children.props.initialPlaybackUrl).toBeInstanceOf(
			Promise,
		);
		expect(mocks.playbackUrl).toHaveBeenCalledOnce();
	});

	const headerProps = async () =>
		(await renderAuthorizedContent()).props.children.props.header.props;

	it("offers a download to a signed-out viewer by default", async () => {
		expect(await headerProps()).toMatchObject({
			canDownload: true,
			hasEdits: false,
		});
	});

	it.each([
		[null, {}, true],
		[{ disableDownloads: false }, { disableDownloads: false }, true],
		[{ disableDownloads: true }, {}, false],
		[null, { disableDownloads: true }, false],
		[{ disableDownloads: true }, { disableDownloads: false }, false],
		[{ disableDownloads: false }, { disableDownloads: true }, false],
	])(
		"with organization %j and video %j, a signed-out viewer can download: %s",
		async (orgSettings, videoSettings, canDownload) => {
			const video = createVideo();
			arrangeRows([
				{
					...video,
					orgSettings,
					videoSettings: { ...video.videoSettings, ...videoSettings },
				},
			]);
			expect(await headerProps()).toMatchObject({
				canDownload,
				hasEdits: false,
			});
		},
	);

	it.each([
		["the share limit hides the video", { quota: true }],
		["the video is still uploading", { hasActiveUpload: true }],
		["the video is a screenshot", { isScreenshot: true }],
		[
			"the cap is an older MediaConvert one",
			{ source: { type: "MediaConvert" } },
		],
		["the cap is an older local one", { source: { type: "local" } }],
	])("offers no viewer download when %s", async (_label, state) => {
		if ("quota" in state) mocks.quota.mockResolvedValue(true);
		const { quota: _quota, ...row } = { quota: false, ...state };
		arrangeRows([{ ...createVideo(), ...row }]);
		expect(await headerProps()).toMatchObject({ canDownload: false });
	});

	it("does not sign media hidden by the shareable link quota", async () => {
		mocks.quota.mockResolvedValue(true);
		const content = await renderAuthorizedContent();
		expect(await content.props.children.props.initialPlaybackUrl).toBeNull();
		expect(content.props.children.props.data.ownerIsOverShareLimit).toBe(true);
		expect(mocks.playbackUrl).not.toHaveBeenCalled();
	});

	it.each([
		{ isScreenshot: true },
		{ hasActiveUpload: true },
		{ source: { type: "desktopSegments" } },
		{ source: { type: "local" } },
		{ source: { type: "MediaConvert" } },
	])("retains the existing player resolution for %j", async (changes) => {
		arrangeRows([{ ...createVideo(), ...changes }]);
		const content = await renderAuthorizedContent();
		expect(content.props.children.props.initialPlaybackUrl).toBeUndefined();
		expect(mocks.playbackUrl).not.toHaveBeenCalled();
	});

	it("keeps the owner's auth context when loading a private screenshot", async () => {
		mocks.authenticated = true;
		arrangeRows([{ ...createVideo(), public: false, isScreenshot: true }]);
		mocks.thumbnailUrl.mockImplementation(() =>
			Effect.flatMap(Effect.context<never>(), (context) =>
				Option.isSome(
					Context.getOption(context, Context.GenericTag("CurrentUser")),
				)
					? Effect.succeed(Option.some("https://media.example.com/image.jpg"))
					: Effect.fail({ _tag: "PolicyDenied" }),
			),
		);

		const content = await renderAuthorizedContent();
		expect(content.props.children.props.screenshotImageUrl).toBe(
			"https://media.example.com/image.jpg",
		);
	});
});

describe("share page MP4 source in the HTML", () => {
	const CHROME =
		"Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/141.0.0.0 Safari/537.36";
	const SIGNED = "https://media.example.com/result.mp4";

	beforeEach(() => {
		mocks.policy.mockReturnValue(Effect.void);
		mocks.thumbnailUrl.mockReturnValue(
			Effect.succeed(Option.some("https://media.example.com/image.jpg")),
		);
		mocks.playbackUrl.mockResolvedValue(SIGNED);
		mocks.quota.mockResolvedValue(false);
		mocks.user.mockResolvedValue(null);
		mocks.authenticated = false;
		mocks.ownerIsPro = false;
		mocks.sharedOrganizations = [];
		mocks.defaultStorage = true;
		mocks.userAgent = CHROME;
		mocks.buildEnv.NEXT_PUBLIC_IS_CAP = "true";
		arrangeRows([createVideo()]);
	});

	it("connects early to Cap's own storage", async () => {
		await renderAuthorizedContent();
		expect(mocks.preconnect).toHaveBeenCalledExactlyOnceWith(
			"https://media.example.com",
			{ crossOrigin: "anonymous" },
		);
	});
	it("does not connect early on the quota screen", async () => {
		mocks.quota.mockResolvedValue(true);
		await renderAuthorizedContent();
		expect(mocks.preconnect).not.toHaveBeenCalled();
	});
	it("does not connect early to other storage", async () => {
		mocks.defaultStorage = false;
		await renderAuthorizedContent();
		expect(mocks.preconnect).not.toHaveBeenCalled();

		mocks.defaultStorage = true;
		for (const other of [
			{ bucket: "bucket" },
			{ storageIntegrationId: "drive" },
		]) {
			arrangeRows([{ ...createVideo(), ...other } as never]);
			await renderAuthorizedContent();
		}
		expect(mocks.preconnect).not.toHaveBeenCalled();
	});
	it("renders the signed URL for Cap's own storage", async () => {
		const content = await renderAuthorizedContent();
		expect(content.props.children.props.serverPlaybackUrl).toBe(SIGNED);
		expect(await content.props.children.props.initialPlaybackUrl).toBe(SIGNED);
		expect(mocks.playbackUrl).toHaveBeenCalledOnce();
	});

	it.each([
		[
			"outside Cap Cloud",
			() => {
				mocks.buildEnv.NEXT_PUBLIC_IS_CAP = undefined;
			},
		],
		[
			"for a storage integration reported by the signer",
			() => {
				mocks.defaultStorage = false;
			},
		],
		[
			"over the shareable link quota",
			() => {
				mocks.quota.mockResolvedValue(true);
			},
		],
		[
			"for iPhone Safari",
			() => {
				mocks.userAgent =
					"Mozilla/5.0 (iPhone; CPU iPhone OS 18_7 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.7 Mobile/15E148 Safari/604.1";
			},
		],
		[
			"for desktop Safari, which may be an iPad",
			() => {
				mocks.userAgent =
					"Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15";
			},
		],
	])("keeps client-side resolution %s", async (_name, arrange) => {
		arrange();
		const content = await renderAuthorizedContent();
		expect(content.props.children.props.serverPlaybackUrl).toBeNull();
	});

	it.each([{ bucket: "custom-bucket" }, { storageIntegrationId: "drive" }])(
		"does not wait for signing for %j",
		async (changes) => {
			arrangeRows([{ ...createVideo(), ...changes }]);
			mocks.playbackUrl.mockReturnValue(new Promise(() => {}));
			const content = await renderAuthorizedContent();
			expect(content.props.children.props.serverPlaybackUrl).toBeNull();
			expect(content.props.children.props.initialPlaybackUrl).toBeInstanceOf(
				Promise,
			);
		},
	);

	it("renders without the URL when signing is slow and still streams it to the player", async () => {
		mocks.playbackUrl.mockReturnValue(
			new Promise((resolve) => setTimeout(() => resolve(SIGNED), 200)),
		);
		const started = Date.now();
		const content = await renderAuthorizedContent();
		expect(Date.now() - started).toBeLessThan(180);
		expect(content.props.children.props.serverPlaybackUrl).toBeNull();
		expect(await content.props.children.props.initialPlaybackUrl).toBe(SIGNED);
	});
});
