import { Context, Effect, Option } from "effect";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { VideosPolicyDeps } from "../../../../packages/web-backend/src/Videos/VideosPolicy";

const state = vi.hoisted(() => ({
	video: null as Record<string, unknown> | null,
	password: null as string | null,
	verifiedPasswords: [] as string[],
	spaces: [] as { id: string; name: string; settings: unknown }[],
	allowedEmailDomain: null as string | null,
	tombstone: null as Date | null,
	uploadPhase: null as string | null,
	viewer: null as { id: string; email: string } | null,
	storageReads: 0,
	queries: [] as string[],
	foreign: null as string | null,
	restricted: null as string | null,
}));

const createdAt = new Date("2026-12-01T10:00:00.000Z");
const secret = "SECRET";

vi.mock("server-only", () => ({}));
vi.mock("@cap/database", () => ({
	db: () => ({
		select: (fields: Record<string, unknown>) => {
			const kind =
				"video" in fields
					? "video"
					: "settings" in fields
						? "spaces"
						: "comments";
			state.queries.push(kind);
			const rows = () => {
				if (kind === "spaces") return state.spaces;
				if (kind === "video") {
					return state.video
						? [
								{
									video: { ...state.video, password: state.password },
									ownerName: "Ada",
									organizationSettings: null,
									organizationTombstoneAt: state.tombstone,
									uploadPhase: state.uploadPhase,
								},
							]
						: [];
				}
				return [
					{
						id: "voice",
						type: "audio",
						content: "",
						timestamp: 44,
						mediaKey: "owner/video1/comments/voice/media.webm",
						mediaDuration: 10,
						parentCommentId: "",
						createdAt,
						authorName: "Olena",
					},
					{
						id: "text",
						type: "text",
						content: `${secret} comment\n\n## Transcript\n<b>x</b>`,
						timestamp: 1,
						mediaKey: null,
						mediaDuration: null,
						parentCommentId: null,
						createdAt,
						authorName: "Olena",
					},
				];
			};
			const query: Record<string, unknown> = {
				limit: async () => rows(),
				orderBy: async () => rows(),
				// biome-ignore lint/suspicious/noThenProperty: Drizzle queries are awaited directly.
				then: (resolve: (value: unknown) => void) => resolve(rows()),
			};
			for (const name of ["from", "innerJoin", "leftJoin", "where"])
				query[name] = () => query;
			return query;
		},
	}),
}));
vi.mock("@cap/web-backend", async () => {
	const { CurrentUser } = await import("@cap/web-domain");
	const { resolveEffectiveVideoRules } = await import(
		"../../../../packages/web-backend/src/Videos/EffectiveVideoRules"
	);
	return {
		resolveEffectiveVideoRules,
		VideosPolicy: Context.GenericTag("MarkdownPolicy"),
		Storage: {
			getAccessForVideo: () =>
				Effect.sync(() => {
					state.storageReads++;
					return [
						{
							getObject: () =>
								Effect.succeed(
									Option.some(
										`WEBVTT\n\n1\n00:00:05.000 --> 00:00:06.000\n${secret} words\n`,
									),
								),
						},
					];
				}),
		},
		provideOptionalAuth: <A, E, R>(effect: Effect.Effect<A, E, R>) =>
			state.viewer
				? effect.pipe(
						Effect.provideService(CurrentUser, {
							...state.viewer,
							activeOrganizationId: "org",
							iconUrlOrKey: Option.none(),
						} as never),
					)
				: effect,
	};
});
vi.mock("@/lib/server", async () => {
	const { Video } = await import("@cap/web-domain");
	const { buildCanViewLoaded } = await import(
		"../../../../packages/web-backend/src/Videos/VideosPolicy"
	);
	const deps: VideosPolicyDeps = {
		repo: {
			getById: () => Effect.succeed(Option.none()),
			hasViewerGrant: (_id, email) =>
				Effect.succeed(email === "invited@example.com"),
			isLinkOpenToAnyone: () => Effect.succeed(false),
		},
		orgsRepo: {
			membershipForVideo: () => Effect.succeed([]),
			allowedEmailDomain: () =>
				Effect.succeed(Option.fromNullable(state.allowedEmailDomain)),
		},
		spacesRepo: {
			membershipForVideo: () => Effect.succeed(Option.none()),
			passwordsForVideo: () => Effect.succeed([]),
		},
	};
	return {
		runPromise: <A, E>(effect: Effect.Effect<A, E, never>) =>
			effect.pipe(
				Effect.provideService(
					Context.GenericTag("MarkdownPolicy") as never,
					{
						canViewLoaded: (video: never, password: never) =>
							buildCanViewLoaded(deps, video, password),
					} as never,
				),
				Effect.provideService(Video.VideoPasswordAttachment, {
					passwords: state.verifiedPasswords,
				}),
				Effect.runPromise,
			),
	};
});
vi.mock("@/lib/share-web-url", () => ({
	resolveShareWebUrl: async () => "https://cap.example",
	resolveForeignShareRedirect: async () => state.foreign,
	resolveRestrictedShareRedirect: async () => state.restricted,
}));
vi.mock("@/lib/video-storage", () => ({
	decodeStorageVideo: (video: unknown) => video,
}));

import { GET } from "@/app/s/[videoId]/markdown/route";

const get = async () => {
	const response = await GET(new Request("https://cap.example/s/video1.md"), {
		params: Promise.resolve({ videoId: "video1" }),
	});
	return { response, body: await response.text() };
};

beforeEach(() => {
	Object.assign(state, {
		video: {
			id: "video1",
			ownerId: "owner",
			orgId: "org",
			name: `${secret} title`,
			public: true,
			createdAt,
			metadata: null,
			duration: 59,
			source: { type: "webMP4" },
			isScreenshot: false,
			settings: null,
			transcriptionStatus: "COMPLETE",
		},
		password: null,
		verifiedPasswords: [],
		spaces: [],
		allowedEmailDomain: null,
		tombstone: null,
		uploadPhase: null,
		viewer: null,
		storageReads: 0,
		queries: [],
		foreign: null,
		restricted: null,
	});
});

const expectNothingShown = async (status: number) => {
	const { response, body } = await get();
	expect(response.status).toBe(status);
	expect(body).not.toContain(secret);
	expect(body).not.toContain("Olena");
	expect(state.storageReads).toBe(0);
	expect(state.queries).not.toContain("comments");
	return body;
};

describe("GET /s/<id>.md", () => {
	it("serves a public video that no cache keeps and no search engine lists", async () => {
		const { response, body } = await get();
		expect(response.status).toBe(200);
		expect(response.headers.get("content-type")).toBe(
			"text/markdown; charset=utf-8",
		);
		expect(response.headers.get("x-robots-tag")).toBe("noindex, nofollow");
		expect(response.headers.get("cache-control")).toBe("private, no-store");
		expect(body).toContain("# SECRET title\n");
		expect(body).toContain("- Page: https://cap.example/s/video1\n");
		expect(body).toContain(
			"- Video (MP4): https://cap.example/api/playlist?videoId=video1&videoType=mp4\n",
		);
		expect(body).toContain("- [0:05] SECRET words\n");
		expect(body).toContain("### Comment 1: Voice at [0:44]");
		expect(body).toContain("comments%2Fvoice%2Fmedia.webm\n");
		expect(body).toContain(
			"> SECRET comment\n>\n> \\## Transcript\n> \\<b>x\\</b>\n",
		);
	});

	it("shows a private video only to its owner and invited viewers", async () => {
		Object.assign(state.video ?? {}, { public: false });
		await expectNothingShown(403);
		state.viewer = { id: "other", email: "other@example.com" };
		await expectNothingShown(403);
		state.viewer = { id: "owner", email: "owner@example.com" };
		expect((await get()).response.status).toBe(200);
		state.viewer = { id: "other", email: "invited@example.com" };
		expect((await get()).response.status).toBe(200);
	});

	it("asks for the password until the browser has it", async () => {
		state.password = "hash";
		expect(await expectNothingShown(403)).toContain("password protected");
		state.verifiedPasswords = ["wrong"];
		await expectNothingShown(403);
		state.verifiedPasswords = ["hash"];
		expect((await get()).response.status).toBe(200);
	});

	it("follows the organization's email rule", async () => {
		state.allowedEmailDomain = "example.com";
		await expectNothingShown(403);
		state.viewer = { id: "other", email: "other@elsewhere.example" };
		await expectNothingShown(403);
		state.viewer = { id: "other", email: "other@example.com" };
		expect((await get()).response.status).toBe(200);
	});

	it("answers 404 for a missing video and a deleted organization", async () => {
		state.tombstone = createdAt;
		await expectNothingShown(404);
		state.video = null;
		await expectNothingShown(404);
	});

	it("leaves out what the video, or a space it is in, turns off", async () => {
		state.spaces = [
			{
				id: "space",
				name: "Space",
				settings: { disableTranscript: true, disableComments: true },
			},
		];
		const { body } = await get();
		expect(body).toContain("The transcript is turned off");
		expect(body).toContain("Comments are turned off");
		expect(body).not.toContain("Olena");
		expect(state.storageReads).toBe(0);
		expect(state.queries).not.toContain("comments");
	});

	it("gives no video address while the video uploads", async () => {
		state.uploadPhase = "uploading";
		expect((await get()).body).not.toContain("Video (MP4)");
	});

	it("follows the share page to the main address", async () => {
		state.foreign = "https://main.example/s/video1";
		const foreign = await get();
		expect(foreign.response.status).toBe(307);
		expect(foreign.response.headers.get("location")).toBe(
			"https://main.example/s/video1.md",
		);
		state.foreign = null;
		state.restricted = "https://main.example/s/video1";
		Object.assign(state.video ?? {}, { public: false });
		const restricted = await get();
		expect(restricted.response.headers.get("location")).toBe(
			"https://main.example/s/video1.md",
		);
	});
});
