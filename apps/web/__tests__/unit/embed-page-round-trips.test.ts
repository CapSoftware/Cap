import { createHash } from "node:crypto";
import { Policy, Video } from "@cap/web-domain";
import { Context, Effect } from "effect";
import type { ComponentProps, ReactElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	query: vi.fn(),
	canView: vi.fn(),
	transcribe: vi.fn(),
	reopenSkipped: vi.fn(),
	resolveImage: vi.fn(),
	getCurrentUser: vi.fn(),
	preconnect: vi.fn(),
	preload: vi.fn(),
	canStartPlaybackInHtml: vi.fn(),
	getSharePlaybackSource: vi.fn(),
	getCustomThumbnailUrl: vi.fn(),
	firstViewDecision: vi.fn(),
	measureFreePlanObjectIfNeeded: vi.fn(),
	after: vi.fn(),
}));

vi.mock("server-only", () => ({}));
vi.mock("@cap/database", async () => {
	const { drizzle } = await import("drizzle-orm/mysql-proxy");
	const client = drizzle(mocks.query);
	return { db: () => client };
});
vi.mock("@cap/database/auth/session", () => ({
	getCurrentUser: mocks.getCurrentUser,
}));
vi.mock("@cap/env", () => ({
	buildEnv: {
		NEXT_PUBLIC_WEB_URL: "https://cap.so",
		NEXT_PUBLIC_IS_CAP: "true",
	},
	serverEnv: () => ({}),
}));
vi.mock("@cap/ui", () => ({ Logo: () => null }));
vi.mock("@cap/utils", () => ({
	userIsPro: (user: { stripeSubscriptionStatus: string | null }) =>
		user.stripeSubscriptionStatus === "active",
}));
vi.mock("@cap/web-backend", async () => {
	const { Context } = await import("effect");
	const { resolveEffectiveVideoRules } = await import(
		"../../../../packages/web-backend/src/Videos/EffectiveVideoRules"
	);
	return {
		ImageUploads: Context.GenericTag("EmbedPerfImages"),
		VideosPolicy: Context.GenericTag("EmbedPerfPolicy"),
		provideOptionalAuth: <A, E, R>(effect: Effect.Effect<A, E, R>) => effect,
		resolveEffectiveVideoRules,
	};
});
vi.mock("@/lib/server", () => ({
	runPromise: <A, E>(effect: Effect.Effect<A, E, unknown>) =>
		effect.pipe(
			Effect.provideService(Context.GenericTag("EmbedPerfPolicy"), {
				canViewLoaded: mocks.canView,
			}),
			Effect.provideService(Context.GenericTag("EmbedPerfImages"), {
				resolveImageUrl: (url: string) =>
					Effect.promise(() => mocks.resolveImage(url)),
			}),
			Effect.runPromise,
		),
	runPromiseExit: <A, E>(effect: Effect.Effect<A, E, unknown>) =>
		effect.pipe(
			Effect.provideService(Context.GenericTag("EmbedPerfPolicy"), {
				canViewLoaded: mocks.canView,
			}),
			Effect.provideService(Context.GenericTag("EmbedPerfImages"), {
				resolveImageUrl: (url: string) =>
					Effect.promise(() => mocks.resolveImage(url)),
			}),
			Effect.runPromiseExit,
		),
}));
vi.mock("next/server", () => ({ after: mocks.after }));
vi.mock("next/headers", () => ({
	headers: async () =>
		new Headers({ "user-agent": "Mozilla/5.0 Chrome/130.0" }),
}));
vi.mock("react-dom", async (importOriginal) => ({
	...(await importOriginal<typeof import("react-dom")>()),
	preconnect: mocks.preconnect,
	preload: mocks.preload,
}));
vi.mock("next/navigation", () => ({
	notFound: () => {
		throw new Error("NOT_FOUND");
	},
}));
vi.mock("@/lib/loom-deferred-processing", () => ({
	getPendingLoomProcessing: () => null,
}));
vi.mock("@/lib/transcribe", () => ({
	reopenSkippedTranscription: mocks.reopenSkipped,
	transcribeVideo: mocks.transcribe,
}));
vi.mock("@/lib/free-plan-measure-probe", () => ({
	firstViewDecision: mocks.firstViewDecision,
	measureFreePlanObjectIfNeeded: mocks.measureFreePlanObjectIfNeeded,
}));
vi.mock("@/lib/share-playback", () => ({
	canStartPlaybackInHtml: mocks.canStartPlaybackInHtml,
	getCustomThumbnailUrl: mocks.getCustomThumbnailUrl,
	getSharePlaybackSource: mocks.getSharePlaybackSource,
}));
vi.mock("@/utils/flags", () => ({ isAiGenerationEnabled: async () => true }));
vi.mock("@/app/embed/[videoId]/_components/EmbedVideo", () => ({
	EmbedVideo: () => null,
}));
vi.mock("@/app/embed/[videoId]/_components/PasswordOverlay", () => ({
	PasswordOverlay: () => null,
}));

import type { EmbedVideo } from "@/app/embed/[videoId]/_components/EmbedVideo";
import EmbedVideoPage from "@/app/embed/[videoId]/page";

const createdAt = "2026-10-20 12:00:00";
const recording = {
	id: "video-1",
	name: "Ten minute walkthrough",
	ownerId: "owner",
	orgId: "org-1",
	createdAt,
	updatedAt: createdAt,
	effectiveCreatedAt: createdAt,
	source: {
		type: "desktopMP4",
		outputKey: "owner/video-1/.recording/outputs/edit-1/attempt.mp4",
		thumbnailKey:
			"owner/video-1/.recording/outputs/edit-1/attempt/screenshot.jpg",
	},
	metadata: { chapters: [{ title: "Introduction", start: 0 }] },
	settings: { defaultPlaybackSpeed: 1.5 },
	duration: 600,
	public: 1,
	isScreenshot: 0,
	transcriptionStatus: "COMPLETE",
};
const owner = {
	email: "owner@example.com",
	stripeSubscriptionStatus: "active",
	thirdPartyStripeSubscriptionId: null,
	name: "Owner",
	image: "avatars/owner.png",
};
let hasActiveUpload: boolean;
let videoData: Record<string, unknown>;
let ownerData: Record<string, unknown> | null;
let earlierVideos: number;
let disableChapters: boolean;

function project(
	query: string,
	tables: Record<string, Record<string, unknown>>,
) {
	return query
		.slice(7, query.indexOf(" from "))
		.split(", ")
		.map((column) => {
			if (column.includes("video_uploads")) return Number(hasActiveUpload);
			if (column.includes(" IS NOT NULL")) return 0;
			const match = /^`(?:(\w+)`\.)?`?(\w+)`$/.exec(column);
			if (!match) throw new Error(`Unexpected projection: ${column}`);
			const table = match[1] ? tables[match[1]] : Object.values(tables)[0];
			return table?.[match[2] ?? ""] ?? null;
		});
}

function rowsFor(query: string) {
	if (query.startsWith("select count(")) return [[earlierVideos]];
	if (query.includes("`subscription_retention`")) return [];
	if (query.includes("from `videos`")) {
		return [
			project(query, {
				videos: videoData,
				organizations: {
					name: "Team",
					settings: { shareableLinkUseOrganizationIcon: true },
					iconUrl: "organizations/team.png",
				},
				shared_videos: { organizationId: "shared-org" },
			}),
		];
	}
	if (query.includes("from `users`"))
		return ownerData ? [project(query, { users: ownerData })] : [];
	if (query.includes("from `space_videos`"))
		return [["space-1", "Project", { disableChapters }, 0]];
	throw new Error(`Unexpected query: ${query}`);
}

async function loadContent(searchParams: Record<string, string> = {}) {
	const page = (await EmbedVideoPage({
		params: Promise.resolve({ videoId: recording.id }),
		searchParams: Promise.resolve(searchParams),
	})) as ReactElement<{ children: [ReactElement, ReactElement | false] }>;
	const content = page.props.children[1];
	if (!content || typeof content.type !== "function")
		throw new Error("Expected embed content");
	const renderContent = content.type as (
		props: unknown,
	) => Promise<ReactElement<ComponentProps<typeof EmbedVideo>>>;
	return renderContent(content.props);
}

beforeEach(() => {
	hasActiveUpload = false;
	videoData = { ...recording };
	ownerData = { ...owner };
	earlierVideos = 0;
	disableChapters = false;
	mocks.query.mockReset().mockImplementation(async (query: string) => ({
		rows: rowsFor(query),
	}));
	mocks.canView.mockReturnValue(Effect.void);
	mocks.resolveImage.mockReset().mockImplementation(async (key: string) => key);
	mocks.getCurrentUser.mockReset().mockResolvedValue({ id: "viewer" });
	mocks.preconnect.mockReset();
	mocks.preload.mockReset();
	mocks.canStartPlaybackInHtml.mockReset().mockReturnValue(true);
	mocks.getSharePlaybackSource.mockReset().mockResolvedValue({
		url: "https://cdn.example.com/owner/video-1/.recording/outputs/edit-1/attempt.mp4?signature=abc",
		key: "owner/video-1/.recording/outputs/edit-1/attempt.mp4",
		defaultStorage: true,
	});
	mocks.getCustomThumbnailUrl
		.mockReset()
		.mockImplementation(
			async (_video: unknown, key: string) => `https://cdn.example.com/${key}`,
		);
	mocks.firstViewDecision.mockReset().mockResolvedValue("play");
	mocks.measureFreePlanObjectIfNeeded.mockReset();
	mocks.after.mockReset();
});

describe("embed page server load", () => {
	it.each([
		[
			{},
			"https://cdn.example.com/owner/video-1/.recording/outputs/edit-1/attempt.mp4?signature=abc",
		],
		[
			{ t: "83" },
			"https://cdn.example.com/owner/video-1/.recording/outputs/edit-1/attempt.mp4?signature=abc",
		],
		[{ autoplay: "true", muted: "true" }, null],
	])("puts the film of %o into the HTML: %s", async (options, url) => {
		const { props } = await loadContent(options);
		expect(props.serverPlaybackUrl).toBe(url);
		expect(mocks.preconnect.mock.calls).toEqual(
			url ? [["https://cdn.example.com", { crossOrigin: "anonymous" }]] : [],
		);
		await expect(props.initialPlaybackUrl).resolves.toBe(
			"https://cdn.example.com/owner/video-1/.recording/outputs/edit-1/attempt.mp4?signature=abc",
		);
	});

	it("keeps player props, settings and owner branding", async () => {
		const { props } = await loadContent({ autoplay: "true", t: "83" });
		expect(props).toMatchObject({
			data: { id: "video-1", duration: 600 },
			user: { id: "viewer" },
			ownerName: "Owner",
			ownerImageUrl: "avatars/owner.png",
			branding: {
				type: "custom",
				name: "Team",
				imageUrl: "organizations/team.png",
			},
			chapters: [{ title: "Introduction", start: 0 }],
			defaultPlaybackSpeed: 1.5,
			autoplay: true,
			startTime: 83,
			minimal: false,
			showPlaybackStatusBadge: false,
		});
		expect(props).not.toHaveProperty("comments");
		await expect(props.initialPlaybackUrl).resolves.toBe(
			"https://cdn.example.com/owner/video-1/.recording/outputs/edit-1/attempt.mp4?signature=abc",
		);
		expect(props.posterUrl).toBeNull();
		expect(mocks.preload).not.toHaveBeenCalled();
		expect(mocks.getCustomThumbnailUrl).not.toHaveBeenCalled();
		expect(props.data).not.toHaveProperty("password");
		expect(props.data).not.toHaveProperty("archivedAt");
		expect(
			mocks.query.mock.calls.some(([query]) =>
				String(query).includes("from `comments`"),
			),
		).toBe(false);
		expect(mocks.transcribe).not.toHaveBeenCalled();
	});

	it("keeps the server source out of incompatible browsers while preserving it for hydration", async () => {
		mocks.canStartPlaybackInHtml.mockReturnValue(false);
		const { props } = await loadContent();
		expect(props.serverPlaybackUrl).toBeNull();
		await expect(props.initialPlaybackUrl).resolves.toBe(
			"https://cdn.example.com/owner/video-1/.recording/outputs/edit-1/attempt.mp4?signature=abc",
		);
	});

	it.each([{ bucket: "custom" }, { storageIntegrationId: "drive" }])(
		"does not wait for remote storage %o before sending the player",
		async (storage) => {
			videoData = { ...recording, ...storage };
			mocks.getSharePlaybackSource.mockReturnValue(new Promise(() => {}));
			const { props } = await loadContent();
			expect(props.serverPlaybackUrl).toBeNull();
			expect(mocks.preconnect).not.toHaveBeenCalled();
		},
	);
	it("checks the published audio-level output before signing it", async () => {
		ownerData = { ...owner, stripeSubscriptionStatus: null };
		const key = "owner/video-1/.recording/outputs/audio-quality-v3/output.mp4";
		videoData = {
			...recording,
			source: {
				...recording.source,
				audioLevelSourceKey: recording.source.outputKey,
				audioLevelOutputKey: key,
			},
		};
		mocks.firstViewDecision.mockResolvedValue("held");
		const markup = renderToStaticMarkup(await loadContent());
		expect(markup).toContain("over its free limit");
		expect(mocks.firstViewDecision).toHaveBeenCalledWith(
			expect.objectContaining({ id: recording.id }),
			key,
		);
		expect(mocks.getSharePlaybackSource).not.toHaveBeenCalled();
	});
	it("keeps the moving preview for web uploads without a custom poster", async () => {
		videoData = { ...recording, source: { type: "webMP4" } };
		const { props } = await loadContent();
		expect(props.posterUrl).toBeNull();
		expect(mocks.getCustomThumbnailUrl).not.toHaveBeenCalled();
	});

	it("leaves playback resolution to the player during an upload", async () => {
		hasActiveUpload = true;
		const { props } = await loadContent();
		expect(props.serverPlaybackUrl).toBeNull();
		expect(props.initialPlaybackUrl).toBeUndefined();
		expect(mocks.getSharePlaybackSource).not.toHaveBeenCalled();
	});

	it("starts transcription after the response instead of before playback resolution", async () => {
		videoData = { ...recording, transcriptionStatus: null };
		await loadContent();
		expect(mocks.after).toHaveBeenCalled();
		const callback = mocks.after.mock.calls[0]?.[0] as
			| (() => Promise<unknown>)
			| undefined;
		expect(callback).toBeDefined();
		await callback?.();
		expect(mocks.transcribe).toHaveBeenCalledWith("video-1", "owner", true);
		expect(mocks.reopenSkipped).not.toHaveBeenCalled();
	});

	it("transcribes a Cap that was skipped once transcripts are back on", async () => {
		videoData = { ...recording, transcriptionStatus: "SKIPPED" };
		await loadContent();
		await mocks.after.mock.calls[0]?.[0]?.();
		expect(mocks.reopenSkipped).toHaveBeenCalledWith("video-1");
		expect(mocks.transcribe).toHaveBeenCalledWith("video-1", "owner", true);
	});

	it("serves a regular Cap video from Cap tables only, with or without the old sdk flag", async () => {
		const plain = await loadContent();
		const flagged = await loadContent({ sdk: "1" });

		expect(flagged.props).toEqual(plain.props);
		expect(plain.props.data).toMatchObject({
			id: "video-1",
			name: "Ten minute walkthrough",
		});
		const queries = mocks.query.mock.calls.map(([query]) => String(query));
		expect(queries.some((query) => query.includes("from `videos`"))).toBe(true);
		expect(queries.some((query) => query.includes("developer_"))).toBe(false);
	});

	it("answers 404 for an ID that is not a regular Cap video and never looks in developer videos", async () => {
		mocks.query.mockImplementation(async (query: string) => ({
			rows: query.includes("from `videos`") ? [] : rowsFor(query),
		}));

		await expect(
			EmbedVideoPage({
				params: Promise.resolve({ videoId: "developer-video-1" }),
				searchParams: Promise.resolve({ sdk: "1" }),
			}),
		).rejects.toThrow("NOT_FOUND");
		const queries = mocks.query.mock.calls.map(([query]) => String(query));
		expect(queries.some((query) => query.includes("developer_"))).toBe(false);
	});

	it("keeps anonymous, minimal and inherited settings behavior", async () => {
		mocks.getCurrentUser.mockResolvedValue(null);
		disableChapters = true;
		const { props } = await loadContent({ slack: "true" });
		expect(props).toMatchObject({
			user: null,
			minimal: true,
			chapters: [],
			branding: { type: "cap" },
			viewerSettings: { disableChapters: true },
		});
		expect(mocks.resolveImage).toHaveBeenCalledTimes(1);
	});

	it("keeps missing owners viewable", async () => {
		ownerData = null;
		const { props } = await loadContent();
		expect(props).toMatchObject({
			ownerName: null,
			ownerImageUrl: null,
			branding: { type: "cap" },
		});
		expect(props).not.toHaveProperty("comments");
		expect(mocks.resolveImage).not.toHaveBeenCalled();
	});

	it("keeps quota failures viewable", async () => {
		ownerData = { ...owner, stripeSubscriptionStatus: null };
		const error = new Error("quota unavailable");
		const log = vi.spyOn(console, "error").mockImplementation(() => {});
		mocks.query.mockImplementation(async (query: string) => {
			if (query.startsWith("select count(")) throw error;
			return { rows: rowsFor(query) };
		});
		expect((await loadContent()).props.data).toMatchObject({ id: "video-1" });
		expect(log).toHaveBeenCalledWith(
			"[EmbedVideoPage] Shareable link quota check failed for video-1:",
			expect.any(Error),
		);
	});

	it("propagates image failures", async () => {
		mocks.resolveImage.mockRejectedValue(new Error("image unavailable"));
		await expect(loadContent()).rejects.toThrow("image unavailable");
	});

	it.each([false, true])(
		"does not load comments or images for blocked content, screenshot=%s",
		async (screenshot) => {
			ownerData = { ...owner, stripeSubscriptionStatus: null };
			videoData = { ...recording, isScreenshot: Number(screenshot) };
			earlierVideos = 25;
			const result = await loadContent();
			expect(renderToStaticMarkup(result)).toContain(
				screenshot ? "Screenshots cannot be embedded" : "over its free limit",
			);
			expect(
				mocks.query.mock.calls.some(([query]) =>
					query.includes("from `comments`"),
				),
			).toBe(false);
			expect(mocks.resolveImage).not.toHaveBeenCalled();
		},
	);

	it("shows the limit message instead of preparing when a limit is already known", async () => {
		ownerData = { ...owner, stripeSubscriptionStatus: null };
		earlierVideos = 25;
		mocks.firstViewDecision.mockResolvedValue("pending");
		const markup = renderToStaticMarkup(await loadContent());
		expect(mocks.firstViewDecision).not.toHaveBeenCalled();
		expect(markup).toContain("over its free limit");
		expect(markup).not.toContain("Preparing video");
		expect(markup).not.toContain('http-equiv="refresh"');
		expect(mocks.getSharePlaybackSource).not.toHaveBeenCalled();
	});

	it("shows preparing for an unmeasured free video within its limits", async () => {
		ownerData = { ...owner, stripeSubscriptionStatus: null };
		mocks.firstViewDecision.mockResolvedValue("pending");
		const markup = renderToStaticMarkup(await loadContent());
		expect(markup).toContain("Preparing video");
		expect(markup).not.toContain("over its free limit");
		expect(mocks.getSharePlaybackSource).not.toHaveBeenCalled();
	});

	it.each([
		new Policy.PolicyDeniedError(),
		new Video.VerifyVideoPasswordError({
			id: Video.VideoId.make("video-1"),
			cause: "not-provided",
		}),
	])("does not load content before authorization succeeds", async (error) => {
		mocks.canView.mockReturnValue(Effect.fail(error));
		await EmbedVideoPage({
			params: Promise.resolve({ videoId: recording.id }),
			searchParams: Promise.resolve({}),
		});
		const queries = mocks.query.mock.calls.map(([query]) => String(query));
		expect(queries).toHaveLength(1);
		expect(queries[0]).toContain("from `videos`");
		expect(mocks.getCurrentUser).not.toHaveBeenCalled();
		expect(mocks.getSharePlaybackSource).not.toHaveBeenCalled();
		expect(mocks.getCustomThumbnailUrl).not.toHaveBeenCalled();
	});

	it.each([
		{ pro: true, expectedRounds: 2, expectedQueries: 3 },
		{ pro: false, expectedRounds: 3, expectedQueries: 4 },
	])(
		"bounds database rounds with one owner read, Pro=$pro",
		async ({ pro, expectedRounds, expectedQueries }) => {
			ownerData = { ...owner, stripeSubscriptionStatus: pro ? "active" : null };
			const pending: Array<() => void> = [];
			mocks.query.mockImplementation(
				(query: string) =>
					new Promise((resolve) => {
						pending.push(() => resolve({ rows: rowsFor(query) }));
					}),
			);
			let settled = false;
			const page = loadContent().finally(() => {
				settled = true;
			});
			let roundTrips = 0;
			let idleTicks = 0;
			for (let tick = 0; tick < 200 && !settled; tick++) {
				const issued = mocks.query.mock.calls.length;
				await new Promise((resolve) => setTimeout(resolve, 0));
				if (mocks.query.mock.calls.length !== issued || pending.length === 0) {
					idleTicks = 0;
					continue;
				}
				if (++idleTicks < 3) continue;
				idleTicks = 0;
				roundTrips++;
				for (const release of pending.splice(0)) release();
			}
			expect(settled).toBe(true);
			expect((await page).props.data).toMatchObject({ id: "video-1" });
			expect({ roundTrips, queries: mocks.query.mock.calls.length }).toEqual({
				roundTrips: expectedRounds,
				queries: expectedQueries,
			});
		},
	);

	it.skipIf(!process.env.CAP_EMBED_PAGE_BENCH).each([
		{ pro: true, imageLatencyMs: 0 },
		{ pro: true, imageLatencyMs: 20 },
		{ pro: false, imageLatencyMs: 0 },
		{ pro: false, imageLatencyMs: 20 },
	])(
		"measures simulated 20ms database latency, Pro=$pro, image latency=$imageLatencyMs",
		async ({ pro, imageLatencyMs }) => {
			ownerData = { ...owner, stripeSubscriptionStatus: pro ? "active" : null };
			mocks.query.mockImplementation(async (query: string) => {
				await new Promise((resolve) => setTimeout(resolve, 20));
				return { rows: rowsFor(query) };
			});
			mocks.resolveImage.mockImplementation(async (key: string) => {
				if (imageLatencyMs)
					await new Promise((resolve) => setTimeout(resolve, imageLatencyMs));
				return key;
			});
			const samples: number[] = [];
			const outputs = new Set<string>();
			for (let iteration = 0; iteration < 22; iteration++) {
				const start = performance.now();
				const result = await loadContent();
				if (iteration > 0) samples.push(performance.now() - start);
				outputs.add(
					createHash("sha256")
						.update(JSON.stringify(result.props))
						.digest("hex"),
				);
			}
			samples.sort((a, b) => a - b);
			expect(outputs.size).toBe(1);
			console.log(
				JSON.stringify({
					pro,
					imageLatencyMs,
					medianMs: samples[10],
					queriesPerLoad: mocks.query.mock.calls.length / 22,
					output: [...outputs][0],
				}),
			);
		},
	);
});
