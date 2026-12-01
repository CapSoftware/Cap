import type { HttpApi } from "@effect/platform";
import { afterAll, beforeEach, expect, it, vi } from "vitest";
import { stripEditorCaptionContent } from "@/lib/editor-caption-access";
import { encodeWebEditorProject } from "@/lib/editor-project-storage";

const videoId = "123e4567-e89b-42d3-a456-426614174000";

const mocks = vi.hoisted(() => ({
	metadata: {} as Record<string, unknown>,
	writes: [] as unknown[],
	disposers: [] as Array<() => Promise<void>>,
}));

vi.mock("@/lib/editor-session", async () => {
	const { Effect } = await import("effect");
	return {
		loadEligibleEditorVideo: (id: string) =>
			Effect.sync(() => ({
				id,
				ownerId: "owner",
				name: "Recording",
				duration: 10,
				source: { type: "webMP4" },
				captionsEnabled: true,
				metadata: mocks.metadata,
			})),
	};
});

vi.mock("@cap/web-backend", async () => {
	const { Context } = await import("effect");
	return { Database: Context.GenericTag("Database") };
});

vi.mock("@/lib/server", async () => {
	const { HttpAuthMiddleware, Organisation, User } = await import(
		"@cap/web-domain"
	);
	const { HttpApiBuilder, HttpServer } = await import("@effect/platform");
	const { Context, Effect, Layer, Option } = await import("effect");
	const auth = Layer.succeed(
		HttpAuthMiddleware,
		Effect.succeed({
			id: User.UserId.make("owner"),
			email: "owner@example.com",
			activeOrganizationId: Organisation.OrganisationId.make("org"),
			iconUrlOrKey: Option.none(),
		}),
	);
	const database = Layer.succeed(Context.GenericTag("Database"), {
		use: (
			callback: (client: unknown) => Promise<unknown>,
		): import("effect").Effect.Effect<unknown> =>
			Effect.promise(() =>
				callback({
					update: () => ({
						set: (value: unknown) => ({
							where: async () => {
								mocks.writes.push(value);
								return [{ affectedRows: 1 }];
							},
						}),
					}),
				}),
			),
	});
	return {
		apiToHandler: (
			api: import("effect").Layer.Layer<
				HttpApi.Api,
				never,
				import("@cap/web-domain").HttpAuthMiddleware
			>,
		) => {
			const handler = api.pipe(
				Layer.provideMerge(auth),
				Layer.provide(database),
				Layer.merge(HttpServer.layerContext),
				HttpApiBuilder.toWebHandler,
			);
			mocks.disposers.push(handler.dispose);
			return handler.handler;
		},
	};
});

import { PUT } from "@/app/api/editor/videos/[videoId]/config/route";

const stored = {
	timeline: { segments: [{ timescale: 1, start: 0, end: 4 }] },
	background: { source: { type: "color" } },
};

function put(body: unknown) {
	return PUT(
		new Request(`https://cap.so/api/editor/videos/${videoId}/config`, {
			method: "PUT",
			headers: { "Content-Type": "application/json" },
			body: JSON.stringify(body),
		}),
	);
}

beforeEach(() => {
	const { project } = encodeWebEditorProject(stored);
	project.savedAt = "2026-01-01T00:00:01.000Z";
	mocks.metadata = { webEditorProject: project };
	mocks.writes = [];
});

afterAll(async () => {
	await Promise.all(mocks.disposers.map((dispose) => dispose()));
});

it("accepts a retried save that the server already stored", async () => {
	const response = await put({
		config: structuredClone(stored),
		expectedSavedAt: "2026-01-01T00:00:00.000Z",
	});
	expect(response.status).toBe(200);
	expect(await response.json()).toEqual({
		saved: true,
		savedAt: "2026-01-01T00:00:01.000Z",
	});
	expect(mocks.writes).toEqual([]);
});

it("still refuses different edits made against an older revision", async () => {
	const response = await put({
		config: {
			...structuredClone(stored),
			timeline: { segments: [{ timescale: 1, start: 0, end: 2 }] },
		},
		expectedSavedAt: "2026-01-01T00:00:00.000Z",
	});
	expect(response.status).toBe(409);
	expect(mocks.writes).toEqual([]);
});

it("saves edits made against the current revision", async () => {
	const response = await put({
		config: {
			...structuredClone(stored),
			timeline: { segments: [{ timescale: 1, start: 0, end: 2 }] },
		},
		expectedSavedAt: "2026-01-01T00:00:01.000Z",
	});
	expect(response.status).toBe(200);
	expect(mocks.writes).toHaveLength(1);
});

it("accepts a retried save whose captions the server kept", async () => {
	const captioned = {
		...structuredClone(stored),
		captions: {
			segments: [{ id: "c1", start: 0, end: 1, text: "Hello" }],
			settings: { enabled: true, exportWithSubtitles: false },
		},
		timeline: {
			...structuredClone(stored.timeline),
			captionSegments: [{ id: "c1", start: 0, end: 1, text: "Hello" }],
		},
	};
	const { project } = encodeWebEditorProject(captioned);
	project.savedAt = "2026-01-01T00:00:01.000Z";
	mocks.metadata = { webEditorProject: project };
	const response = await put({
		config: stripEditorCaptionContent(structuredClone(captioned)),
		expectedSavedAt: "2026-01-01T00:00:00.000Z",
		preserveExistingPaidCaptions: true,
	});
	expect(response.status).toBe(200);
	expect(await response.json()).toEqual({
		saved: true,
		savedAt: "2026-01-01T00:00:01.000Z",
	});
	expect(mocks.writes).toEqual([]);
});
