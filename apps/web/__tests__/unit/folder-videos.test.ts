import { Database, ImageUploads } from "@cap/web-backend";
import { Folder, Organisation, Space } from "@cap/web-domain";
import { Effect } from "effect";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { getVideosByFolderId } from "@/lib/folder";
import { readDistinctVideoIds } from "../fixtures/distinct-video-ids";

const mocks = vi.hoisted(() => ({
	query: vi.fn(),
	resolveImageUrl: vi.fn((key: string) => `https://example.com/${key}`),
}));

vi.mock("server-only", () => ({}));
vi.mock("@cap/web-backend", async () => {
	const { drizzle } = await import("drizzle-orm/mysql-proxy");
	const { Effect } = await import("effect");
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
			resolveImageUrl: (key: string) =>
				Effect.sync(() => mocks.resolveImageUrl(key)),
		},
	}) {}
	return { Database, ImageUploads, resolveEffectiveVideoRules };
});

beforeEach(() => {
	mocks.query.mockResolvedValue({ rows: [] });
});

function videoRow(
	id: string,
	duration: number | null,
	sharedOrganizations: {
		id: string;
		name: string;
		iconUrl: string | null;
	}[] = [],
) {
	return [
		id,
		"owner-1",
		"Product walkthrough",
		"2026-10-23 12:00:00",
		true,
		null,
		{ type: "webMP4" },
		false,
		duration,
		null,
		"org-1",
		0,
		0,
		sharedOrganizations,
		"Owner",
		"2026-10-23 12:00:00",
		false,
		false,
	];
}

it("resolves each icon once across videos and sharing lists per folder load", async () => {
	const ids = ["video-1", "video-2"];
	const org = { id: "org-1", name: "Team", iconUrl: "org.png" };
	mocks.query.mockImplementation(async (query: string) => {
		if (query.includes("`folder_videos_page`"))
			return { rows: ids.map((id) => videoRow(id, 10, [org])) };
		if (query.includes("from `space_videos`"))
			return {
				rows: ids.map((id) => [
					id,
					"space-1",
					"Space",
					org.id,
					"space.png",
					null,
					0,
				]),
			};
		if (query.includes("from `shared_videos`"))
			return {
				rows: ids.map((id) => [id, org.id, org.name, org.id, org.iconUrl]),
			};
		return { rows: [] };
	});

	const load = getVideosByFolderId(Folder.FolderId.make("folder-1"), {
		variant: "user",
	}).pipe(Effect.provide([Database.Default, ImageUploads.Default]));

	const videos = await Effect.runPromise(load);
	expect(mocks.resolveImageUrl).toHaveBeenCalledTimes(2);
	expect(videos).toMatchObject(
		ids.map((id) => ({
			id,
			sharedSpaces: [
				{ id: "space-1", iconUrl: "https://example.com/space.png" },
				{ id: org.id, iconUrl: "https://example.com/org.png" },
			],
			sharedOrganizations: [
				{ id: org.id, iconUrl: "https://example.com/org.png" },
			],
		})),
	);

	await Effect.runPromise(load);
	expect(mocks.resolveImageUrl).toHaveBeenCalledTimes(4);
});

describe.each([
	{ variant: "user" } as const,
	{ variant: "space", spaceId: Space.SpaceId.make("space-1") } as const,
	{
		variant: "org",
		organizationId: Organisation.OrganisationId.make("org-1"),
	} as const,
])("$variant folder videos", (root) => {
	it.each([125.5, null])(
		"preserves a stored duration of %s",
		async (duration) => {
			mocks.query.mockResolvedValueOnce({
				rows: [videoRow("video-1", duration)],
			});
			const videos = await getVideosByFolderId(
				Folder.FolderId.make("folder-1"),
				root,
			).pipe(
				Effect.provide(Database.Default),
				Effect.provide(ImageUploads.Default),
				Effect.runPromise,
			);

			expect(videos).toMatchObject([
				{
					id: "video-1",
					source: { type: "webMP4" },
					duration: duration ?? undefined,
					hasActiveUpload: false,
				},
			]);
		},
	);
});

describe.each([
	{ variant: "user" } as const,
	{ variant: "space", spaceId: Space.SpaceId.make("space-1") } as const,
	{
		variant: "org",
		organizationId: Organisation.OrganisationId.make("org-1"),
	} as const,
])("$variant folder listing", (root) => {
	it("lists every video in the folder and sorts only by selected columns", async () => {
		await getVideosByFolderId(Folder.FolderId.make("folder-1"), root).pipe(
			Effect.provide(Database.Default),
			Effect.provide(ImageUploads.Default),
			Effect.runPromise,
		);
		const queries = mocks.query.mock.calls.map(([query]) => String(query));
		expect(queries).toHaveLength(1);
		expect(queries[0]).not.toMatch(/ limit /);
		const page = readDistinctVideoIds(queries);
		if (root.variant === "user") {
			expect(page).toBeNull();
			return;
		}
		expect(page?.paged).toBe(false);
		expect(page?.columns).toEqual(
			expect.arrayContaining(page?.sortColumns ?? []),
		);
	});
});
