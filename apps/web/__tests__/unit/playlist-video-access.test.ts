import type { DbClient } from "@cap/web-backend/src/Database";
import type { HttpApi } from "@effect/platform";
import type { Context, Layer as EffectLayer } from "effect";
import { afterAll, beforeEach, describe, expect, it, vi } from "vitest";

const API_KEY = "0b5ed2c4-6f53-4a67-9d3c-2a7a1e8f4b10";

const mocks = vi.hoisted(() => ({
	apiKey: null as string | null,
	sessionUserId: null as string | null,
	cookiePasswords: [] as string[],
	dispose: async () => {},
}));

vi.mock("server-only", () => ({}));

vi.mock("@cap/database/auth/session", () => ({
	getSessionUser: async () =>
		mocks.sessionUserId === null
			? { session: null, user: null }
			: {
					session: { user: { id: mocks.sessionUserId } },
					user: viewerRow(mocks.sessionUserId),
				},
}));

vi.mock("@cap/env", () => ({
	serverEnv: () => ({
		WEB_URL: "https://cap.so",
		DATABASE_ENCRYPTION_KEY: "11".repeat(32),
	}),
	buildEnv: { NEXT_PUBLIC_WEB_URL: "https://cap.so" },
	NODE_ENV: "test",
}));

vi.mock("@cap/web-backend", async (importOriginal) => {
	const actual = await importOriginal<typeof import("@cap/web-backend")>();
	const { Context, Effect, Option } = await import("effect");
	const { Video } = await import("@cap/web-domain");
	const bucket = {
		provider: "s3",
		getObject: () =>
			Effect.succeed(
				Option.some(
					JSON.stringify({
						version: 2,
						video_init_uploaded: true,
						audio_init_uploaded: true,
						video_segments: [1],
						audio_segments: [1],
						is_complete: true,
					}),
				),
			),
		getSignedObjectUrl: (key: string) =>
			Effect.succeed(`https://media.example.com/${key}`),
		listObjects: ({ prefix }: { prefix: string }) =>
			Effect.succeed({ Contents: [{ Key: prefix, Size: 764 }] }),
	};
	return {
		...actual,
		Storage: Object.assign(Context.GenericTag("PlaylistAccessTestStorage"), {
			getAccessForVideo: () =>
				Effect.succeed([bucket, Option.some({})] as const),
		}),
		Videos: Object.assign(Context.GenericTag("PlaylistAccessTestVideos"), {
			testService: {
				getByIdForViewing: (id: string) =>
					Video.verifyPasswordCandidates({ id } as never, ["hash-right"]).pipe(
						Effect.as(
							Option.some([
								{
									id,
									ownerId: "owner",
									source: { type: "desktopSegments" },
								},
							]),
						),
					),
			},
		}),
	};
});

vi.mock("@/lib/server", async () => {
	const { Database, Storage, Videos } = await import("@cap/web-backend");
	const { Video } = await import("@cap/web-domain");
	const { HttpApiBuilder, HttpServer } = await import("@effect/platform");
	const { Effect, Layer } = await import("effect");
	const { MySqlDialect } = await import("drizzle-orm/mysql-core");
	const dialect = new MySqlDialect();
	const client = {
		select: () => {
			const query = {
				from: () => query,
				leftJoin: () => query,
				where: async (condition: import("drizzle-orm").SQL) => {
					const [key] = dialect.sqlToQuery(condition).params;
					return key === mocks.apiKey && key !== null
						? [{ users: viewerRow("viewer"), auth_api_keys: { id: key } }]
						: [];
				},
			};
			return query;
		},
	};
	const database = Layer.succeed(
		Database,
		Database.make({
			use: (callback) =>
				Effect.promise(() => callback(client as unknown as DbClient)),
		}),
	);
	const cookieAttachment = Layer.effect(
		Video.VideoPasswordAttachment,
		Effect.sync(() => ({ passwords: mocks.cookiePasswords })),
	);
	return {
		apiToHandler: (
			api: EffectLayer.Layer<
				HttpApi.Api,
				never,
				| Context.Tag.Identifier<typeof Storage>
				| Context.Tag.Identifier<typeof Videos>
				| Context.Tag.Identifier<typeof Database>
			>,
		) => {
			const videos = Videos as unknown as {
				testService: Context.Tag.Service<typeof Videos>;
			};
			const handler = api.pipe(
				Layer.provide(
					HttpApiBuilder.middleware(Effect.provide(cookieAttachment)),
				),
				Layer.provideMerge(
					Layer.succeed(Storage, {} as Context.Tag.Service<typeof Storage>),
				),
				Layer.provideMerge(Layer.succeed(Videos, videos.testService)),
				Layer.provideMerge(database),
				Layer.merge(HttpServer.layerContext),
				HttpApiBuilder.toWebHandler,
			);
			mocks.dispose = handler.dispose;
			return handler.handler;
		},
	};
});

vi.mock("@/lib/shareable-link-quota", () => ({
	isVideoLockedByShareableLinkLimit: async () => false,
}));

import { encrypt } from "@cap/database/crypto";

function viewerRow(id: string) {
	return {
		id,
		email: `${id}@example.com`,
		activeOrganizationId: "org",
		image: null,
	};
}

import { GET } from "@/app/api/playlist/route";

const token = (
	overrides: Partial<{
		videoId: string;
		userId: string;
		hashes: string[];
		expiresAt: number;
	}> = {},
) =>
	encrypt(
		JSON.stringify({
			videoId: "recording",
			userId: "viewer",
			hashes: ["hash-right"],
			expiresAt: Date.now() + 60_000,
			...overrides,
		}),
	);

const request = (accessToken?: string, apiKey: string | null = API_KEY) =>
	GET(
		new Request(
			"https://cap.so/api/playlist?videoId=recording&videoType=segments-master",
			{
				headers: {
					...(accessToken ? { "x-cap-video-access": accessToken } : {}),
					...(apiKey ? { authorization: `Bearer ${apiKey}` } : {}),
				},
			},
		),
	);

describe("Password protected playlists", () => {
	beforeEach(() => {
		mocks.apiKey = API_KEY;
		mocks.sessionUserId = null;
		mocks.cookiePasswords = [];
	});
	afterAll(() => mocks.dispose());

	it("plays with a mobile access token for the right password", async () => {
		expect((await request(await token())).status).toBe(200);
	});

	it("refuses a mobile access token for the wrong password", async () => {
		const accessToken = await token({ hashes: ["hash-wrong"] });
		expect((await request(accessToken)).status).toBe(403);
	});

	it("refuses a mobile access token issued for another video", async () => {
		const accessToken = await token({ videoId: "another" });
		expect((await request(accessToken)).status).toBe(403);
	});

	it("refuses a mobile access token issued to another user", async () => {
		const accessToken = await token({ userId: "someone-else" });
		expect((await request(accessToken)).status).toBe(403);
	});

	it("refuses an expired mobile access token", async () => {
		const accessToken = await token({ expiresAt: Date.now() - 1 });
		expect((await request(accessToken)).status).toBe(403);
	});

	it("ignores a mobile access token without a signed in viewer", async () => {
		expect((await request(await token(), null)).status).toBe(403);
	});

	it("ignores a mobile access token sent with an unknown API key", async () => {
		mocks.apiKey = "9c1f7e2a-3b4d-4e5f-8a6b-7c8d9e0f1a2b";
		expect((await request(await token())).status).toBe(403);
	});

	it("accepts the token from a viewer signed in on the web", async () => {
		mocks.sessionUserId = "viewer";
		expect((await request(await token(), null)).status).toBe(200);
	});

	it("refuses a request with neither a token nor a cookie", async () => {
		expect((await request()).status).toBe(403);
	});

	it("refuses a token that does not decrypt", async () => {
		expect((await request("not-a-token")).status).toBe(403);
	});

	it("still plays with the share page's password cookie", async () => {
		mocks.cookiePasswords = ["hash-right"];
		expect((await request(undefined, null)).status).toBe(200);
	});

	it("still refuses a cookie with the wrong password", async () => {
		mocks.cookiePasswords = ["hash-wrong"];
		expect((await request()).status).toBe(403);
	});

	it("plays when the cookie is wrong but the token is right", async () => {
		mocks.cookiePasswords = ["hash-wrong"];
		expect((await request(await token())).status).toBe(200);
	});
});
