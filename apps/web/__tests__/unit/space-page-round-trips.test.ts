import { Database, ImageUploads } from "@cap/web-backend";
import {
	CurrentUser,
	Folder,
	Organisation,
	Space,
	User,
} from "@cap/web-domain";
import { drizzle } from "drizzle-orm/mysql-proxy";
import { Effect, Layer, Option } from "effect";
import { beforeEach, describe, expect, it, vi } from "vitest";
import SharedCapsPage from "@/app/(org)/dashboard/spaces/[spaceId]/page";
import { getVideosByFolderId } from "@/lib/folder";
import {
	Database as BackendDatabase,
	type DbClient,
} from "../../../../packages/web-backend/src/Database";
import { OrganisationsPolicy } from "../../../../packages/web-backend/src/Organisations/OrganisationsPolicy";
import { Spaces } from "../../../../packages/web-backend/src/Spaces";
import { SpacesPolicy } from "../../../../packages/web-backend/src/Spaces/SpacesPolicy";
import { cardMetadata, fullVideoMetadata } from "../fixtures/cap-card-metadata";
import { readDistinctVideoIds } from "../fixtures/distinct-video-ids";

const mocks = vi.hoisted(() => ({
	query: vi.fn(),
	spaceOrOrg: null as unknown,
}));

vi.mock("server-only", () => ({}));
vi.mock("@cap/database", async () => {
	const { drizzle } = await import("drizzle-orm/mysql-proxy");
	const client = drizzle(mocks.query);
	return { db: () => client };
});
vi.mock("@cap/database/auth/session", () => ({
	getCurrentUser: async () => ({ id: "user-1", activeOrganizationId: "org-1" }),
}));
vi.mock("@cap/env", () => ({ serverEnv: () => ({}) }));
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
		succeed: { resolveImageUrl: (value: string) => Effect.succeed(value) },
	}) {}
	class Spaces extends Effect.Service<Spaces>()("Spaces", {
		succeed: { getSpaceOrOrg: () => Effect.succeed(mocks.spaceOrOrg) },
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

const PAGE_SIZE = 15;
const LIST_COLUMNS = {
	space: [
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
	],
	folder: [
		"owner-1",
		"Walkthrough",
		"2026-10-23 12:00:00",
		true,
		null,
		{ type: "webMP4" },
		false,
		60,
		null,
		"org-1",
		0,
		0,
		[],
		"Owner",
		"2026-10-23 12:00:00",
		false,
		false,
	],
};

function listRows(columns: unknown[]) {
	return Array.from({ length: PAGE_SIZE }, (_, index) => [
		`video-${index}`,
		...columns,
	]);
}

// Holds every query until the page has issued all the queries it can without
// an answer, then answers them together. Each release is one database round
// trip on the page's critical path.
async function countRoundTrips(
	load: () => Promise<unknown>,
	columns: unknown[],
) {
	const pending: Array<() => void> = [];
	mocks.query.mockImplementation(
		(sql: string) =>
			new Promise((resolve) =>
				pending.push(() =>
					resolve({
						rows: sql.includes(" group by ") ? listRows(columns) : [],
					}),
				),
			),
	);

	let settled = false;
	const result = load().finally(() => {
		settled = true;
	});
	let roundTrips = 0;
	let idleTicks = 0;
	while (!settled) {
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
	await result;
	return { roundTrips, queries: mocks.query.mock.calls.length };
}

beforeEach(() => {
	mocks.query.mockReset();
});

describe("space and folder page round trips", () => {
	it("loads a space page in two round trips", async () => {
		mocks.spaceOrOrg = {
			variant: "space",
			space: { id: "space-1", organizationId: "org-1", iconUrl: null },
		};
		const result = await countRoundTrips(
			() =>
				SharedCapsPage({
					params: Promise.resolve({ spaceId: "space-1" }),
					searchParams: Promise.resolve({}),
				}),
			LIST_COLUMNS.space,
		);
		expect(result).toEqual({ roundTrips: 2, queries: 8 });
	});

	it("loads an organization page in two round trips", async () => {
		mocks.spaceOrOrg = {
			variant: "organization",
			organization: { id: "org-1", name: "Org", ownerId: "owner-1" },
		};
		const result = await countRoundTrips(
			() =>
				SharedCapsPage({
					params: Promise.resolve({ spaceId: "org-1" }),
					searchParams: Promise.resolve({}),
				}),
			LIST_COLUMNS.space,
		);
		expect(result).toEqual({ roundTrips: 2, queries: 7 });
	});

	it("looks up the space and the organization together", async () => {
		const client = drizzle(mocks.query) as unknown as DbClient;
		const result = await countRoundTrips(
			() =>
				Effect.flatMap(Spaces, (spaces) =>
					spaces.getSpaceOrOrg(Space.SpaceId.make("space-1")),
				).pipe(
					Effect.provide(Spaces.DefaultWithoutDependencies),
					Effect.provideService(
						BackendDatabase,
						BackendDatabase.make({
							use: (callback) => Effect.promise(() => callback(client)),
						}),
					),
					Effect.provideService(
						SpacesPolicy,
						SpacesPolicy.make({
							isMember: () => Effect.void,
							isOwner: () => Effect.void,
							isAdmin: () => Effect.void,
						}),
					),
					Effect.provideService(
						OrganisationsPolicy,
						OrganisationsPolicy.make({
							isMember: () => Effect.void,
							isOwner: () => Effect.void,
							isAdminOrOwner: () => Effect.void,
						}),
					),
					Effect.provideService(CurrentUser, {
						id: User.UserId.make("user-1"),
						email: "user@example.com",
						activeOrganizationId: Organisation.OrganisationId.make("org-1"),
						iconUrlOrKey: Option.none(),
					}),
					Effect.runPromise,
				),
			[],
		);

		expect(result).toEqual({ roundTrips: 1, queries: 2 });
	});

	it("loads folder videos in two round trips", async () => {
		const result = await countRoundTrips(
			() =>
				getVideosByFolderId(Folder.FolderId.make("folder-1"), {
					variant: "user",
				}).pipe(
					Effect.provide(Database.Default),
					Effect.provide(ImageUploads.Default),
					Effect.runPromise,
				),
			LIST_COLUMNS.folder,
		);
		expect(result).toEqual({ roundTrips: 2, queries: 4 });
	});
});

describe("space and organization page pagination", () => {
	it.each([
		{
			name: "space",
			spaceId: "space-1",
			alias: "space_videos_page",
			spaceOrOrg: {
				variant: "space",
				space: { id: "space-1", organizationId: "org-1", iconUrl: null },
			},
		},
		{
			name: "organization",
			spaceId: "org-1",
			alias: "org_videos_page",
			spaceOrOrg: {
				variant: "organization",
				organization: { id: "org-1", name: "Org", ownerId: "owner-1" },
			},
		},
	])(
		"limits distinct $name video ids before joining comments",
		async ({ spaceId, alias, spaceOrOrg }) => {
			mocks.query.mockResolvedValue({ rows: [] });
			mocks.spaceOrOrg = spaceOrOrg;
			await SharedCapsPage({
				params: Promise.resolve({ spaceId }),
				searchParams: Promise.resolve({ page: "3", limit: "10" }),
			});

			const calls = mocks.query.mock.calls.map(
				([query, params]) => [String(query), params as unknown[]] as const,
			);
			const page = readDistinctVideoIds(calls.map(([query]) => query));
			expect(page).toMatchObject({ alias, paged: true });
			expect(page?.columns).toEqual(
				expect.arrayContaining(page?.sortColumns ?? []),
			);
			const [, params] = calls.find(([query]) => query.includes(alias)) ?? [];
			expect(params?.slice(-2)).toEqual([10, 20]);
		},
	);
});

describe("space and organization page metadata", () => {
	it.each([
		{
			name: "space",
			spaceId: "space-1",
			spaceOrOrg: {
				variant: "space",
				space: { id: "space-1", organizationId: "org-1", iconUrl: null },
			},
		},
		{
			name: "organization",
			spaceId: "org-1",
			spaceOrOrg: {
				variant: "organization",
				organization: { id: "org-1", name: "Org", ownerId: "owner-1" },
			},
		},
	])(
		"sends only the metadata the cards use on the $name page",
		async ({ spaceId, spaceOrOrg }) => {
			const row: unknown[] = ["video-1", ...LIST_COLUMNS.space];
			row[4] = fullVideoMetadata;
			mocks.query.mockImplementation(async (sql: string) => ({
				rows: sql.includes(" group by ") ? [row] : [],
			}));
			mocks.spaceOrOrg = spaceOrOrg;
			const page = await SharedCapsPage({
				params: Promise.resolve({ spaceId }),
				searchParams: Promise.resolve({}),
			});

			expect(page?.props.data).toMatchObject([{ id: "video-1" }]);
			expect(page?.props.data[0].metadata).toEqual(cardMetadata);
		},
	);
});
