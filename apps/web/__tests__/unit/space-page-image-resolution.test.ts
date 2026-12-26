import type { Database, ImageUploads, Spaces } from "@cap/web-backend";
import { Effect, Layer } from "effect";
import type { ComponentProps, ReactElement } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import SharedCapsPage from "@/app/(org)/dashboard/spaces/[spaceId]/page";
import type { SharedCaps } from "@/app/(org)/dashboard/spaces/[spaceId]/SharedCaps";

const mocks = vi.hoisted(() => ({
	query: vi.fn(),
	resolveImageUrl: vi.fn(),
	spaceOrOrg: null as unknown,
}));

vi.mock("server-only", () => ({}));
vi.mock("@cap/database", async () => {
	const { drizzle } = await import("drizzle-orm/mysql-proxy");
	const client = drizzle(mocks.query);
	return { db: () => client };
});
vi.mock("@cap/database/auth/session", () => ({
	getCurrentUser: async () => ({
		id: "user-1",
		activeOrganizationId: "org-1",
	}),
}));
vi.mock("@cap/env", () => ({ serverEnv: () => ({}) }));
vi.mock("@/lib/seeded-thumbnails", () => ({
	seedThumbnailUrls: () => undefined,
}));
vi.mock("@cap/web-backend", async () => {
	const { drizzle } = await import("drizzle-orm/mysql-proxy");
	const { Effect, Layer } = await import("effect");
	const { resolveEffectiveVideoRules } = await import(
		"../../../../packages/web-backend/src/Videos/EffectiveVideoRules"
	);
	const client = drizzle(mocks.query);
	class Database extends Effect.Service<Database>()("Database", {
		succeed: {
			use: <T>(callback: (db: typeof client) => Promise<T>) =>
				Effect.promise(() => callback(client)),
		},
	}) {}
	class ImageUploads extends Effect.Service<ImageUploads>()("ImageUploads", {
		succeed: {
			resolveImageUrl: (value: string) => mocks.resolveImageUrl(value),
		},
	}) {}
	class Spaces extends Effect.Service<Spaces>()("Spaces", {
		succeed: {
			getSpaceOrOrg: () => Effect.succeed(mocks.spaceOrOrg),
		},
	}) {}
	return {
		Database,
		ImageUploads,
		Spaces,
		makeCurrentUserLayer: () => Layer.empty,
		resolveEffectiveVideoRules,
	};
});
vi.mock("@/lib/server", async () => {
	const { Database, ImageUploads, Spaces } = await import("@cap/web-backend");
	return {
		runPromise: <A, E>(
			effect: Effect.Effect<A, E, Database | ImageUploads | Spaces>,
		) =>
			Effect.runPromise(
				Effect.provide(
					effect,
					Layer.mergeAll(
						Database.Default,
						ImageUploads.Default,
						Spaces.Default,
					),
				),
			),
	};
});
vi.mock("@/app/(org)/dashboard/spaces/[spaceId]/SharedCaps", () => ({
	SharedCaps: () => null,
}));

const VIDEO_COUNT = 5;
const VIDEO_COLS = [
	"owner-1",
	"Walkthrough",
	"2026-10-23 12:00:00",
	null,
	false,
	60,
	true,
	null,
	false,
	0,
	0,
	"Owner",
	"2026-10-23 12:00:00",
	false,
];

function mockQueries() {
	mocks.query.mockImplementation((sql: string) => {
		if (sql.includes(" group by ")) {
			return Promise.resolve({
				rows: Array.from({ length: VIDEO_COUNT }, (_, i) => [
					`video-${i}`,
					...VIDEO_COLS,
				]),
			});
		}
		if (sql.startsWith("select COUNT(DISTINCT")) {
			return Promise.resolve({ rows: [[VIDEO_COUNT]] });
		}
		if (
			sql.includes("`space_videos` inner join `spaces`") &&
			sql.includes(" in (")
		) {
			return Promise.resolve({
				rows: Array.from({ length: VIDEO_COUNT }, (_, i) => [
					[
						`video-${i}`,
						"space-1",
						"Engineering",
						"org-1",
						"spaces/space-1/icon.png",
						null,
						false,
					],
					[`video-${i}`, "space-2", "No Icon", "org-1", null, null, false],
				]).flat(),
			});
		}
		if (
			sql.includes("`shared_videos` inner join `organizations`") &&
			sql.includes(" in (")
		) {
			return Promise.resolve({
				rows: Array.from({ length: VIDEO_COUNT }, (_, i) => [
					`video-${i}`,
					"org-1",
					"Acme",
					"org-1",
					"organizations/org-1/icon.png",
				]),
			});
		}
		return Promise.resolve({ rows: [] });
	});
}

const loadPage = () =>
	SharedCapsPage({
		params: Promise.resolve({ spaceId: "space-1" }),
		searchParams: Promise.resolve({}),
	}) as Promise<ReactElement<ComponentProps<typeof SharedCaps>>>;

describe("space page shared-space icon resolution", () => {
	beforeEach(() => {
		mocks.query.mockReset();
		mocks.resolveImageUrl.mockReset();
		mockQueries();
		mocks.spaceOrOrg = {
			variant: "organization",
			organization: {
				id: "org-1",
				name: "Acme",
				iconUrl: null,
			},
		};
	});

	it("signs each distinct shared-space and org icon once per page load", async () => {
		let seq = 0;
		mocks.resolveImageUrl.mockImplementation((key: string) =>
			Effect.sync(() => `signed-${++seq}:${key}`),
		);

		const page = await loadPage();

		expect(mocks.resolveImageUrl).toHaveBeenCalledTimes(2);
		expect(page.props.data).toHaveLength(VIDEO_COUNT);
		for (const video of page.props.data) {
			expect(video.sharedSpaces).toEqual([
				expect.objectContaining({
					id: "space-1",
					iconUrl: "signed-1:spaces/space-1/icon.png",
				}),
				expect.objectContaining({
					id: "space-2",
					iconUrl: null,
				}),
				expect.objectContaining({
					id: "org-1",
					iconUrl: "signed-2:organizations/org-1/icon.png",
				}),
			]);
		}
	});

	it("re-signs icons on a subsequent request instead of caching across renders", async () => {
		let generation = 0;
		mocks.resolveImageUrl.mockImplementation((key: string) =>
			Effect.sync(() => `gen-${generation}:${key}`),
		);

		generation = 1;
		const first = await loadPage();
		generation = 2;
		const second = await loadPage();

		expect(mocks.resolveImageUrl).toHaveBeenCalledTimes(4);
		expect(first.props.data[0]?.sharedSpaces?.[0]?.iconUrl).toBe(
			"gen-1:spaces/space-1/icon.png",
		);
		expect(second.props.data[0]?.sharedSpaces?.[0]?.iconUrl).toBe(
			"gen-2:spaces/space-1/icon.png",
		);
	});

	it("propagates signing failures", async () => {
		mocks.resolveImageUrl.mockImplementation(() =>
			Effect.fail(new Error("signing failed")),
		);

		await expect(loadPage()).rejects.toThrow("signing failed");
	});
});
