import { Organisation, User, Video } from "@cap/web-domain";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { FreePlanFit } from "@/lib/free-plan-measure";

type OrganizationRow = {
	id: string;
	name: string;
	ownerId: string;
	memberRole: string | null;
};

type CapRow = {
	id: string;
	ownerId: string;
	orgId: string;
	createdAt: string;
	metadata: string | null;
	duration: number | null;
	isScreenshot: boolean;
	bucketId: string | null;
	bucketOwnerId: string | null;
	bucketOrganizationId: string | null;
	storageIntegrationId: string | null;
	storageIntegrationOwnerId: string | null;
	storageIntegrationOrganizationId: string | null;
	uploadVideoId: string | null;
};

const mocks = vi.hoisted(() => ({
	query: vi.fn(),
	user: null as { id: string } | null,
	cap: null as CapRow | null,
	organizations: [] as OrganizationRow[],
	imports: [] as Array<{ source: string; sourceId: string }>,
	targetHasImport: false,
	updatedVideos: 1,
	freePlanFit: vi.fn(async (): Promise<FreePlanFit> => "fits"),
	revalidatePath: vi.fn(),
}));

vi.mock("@cap/database", async () => {
	const { drizzle } = await import("drizzle-orm/mysql-proxy");
	const proxy = drizzle(mocks.query);
	return {
		db: () =>
			Object.assign(proxy, {
				transaction: <T>(run: (tx: typeof proxy) => Promise<T>) => run(proxy),
			}),
	};
});
vi.mock("@cap/database/auth/session", () => ({
	getCurrentUser: async () => mocks.user,
}));
vi.mock("next/cache", () => ({ revalidatePath: mocks.revalidatePath }));
vi.mock("@/lib/free-plan-measure", () => ({
	freePlanFitInOrganization: mocks.freePlanFit,
}));

const { getCapOrganizationMoveOptions, moveCapToOrganization } = await import(
	"@/actions/videos/move-to-organization"
);

const videoId = Video.VideoId.make("cap-1");
const source = Organisation.OrganisationId.make("org-source");
const target = Organisation.OrganisationId.make("org-target");
const owner = User.UserId.make("owner");

function capRow(overrides: Partial<CapRow> = {}): CapRow {
	return {
		id: videoId,
		ownerId: owner,
		orgId: source,
		createdAt: "2026-11-30 10:00:00.000",
		metadata: null,
		duration: 400,
		isScreenshot: false,
		bucketId: null,
		bucketOwnerId: null,
		bucketOrganizationId: null,
		storageIntegrationId: null,
		storageIntegrationOwnerId: null,
		storageIntegrationOrganizationId: null,
		uploadVideoId: null,
		...overrides,
	};
}

function reply(sql: string, _params: unknown[], method: string) {
	if (method === "execute") {
		const affectedRows = sql.startsWith("update `videos`")
			? mocks.updatedVideos
			: 1;
		return { rows: [{ affectedRows, insertId: 0 }] };
	}
	if (sql.includes("from `videos`")) {
		const cap = mocks.cap;
		return {
			rows: cap
				? [
						[
							cap.id,
							cap.ownerId,
							cap.orgId,
							cap.createdAt,
							cap.metadata,
							cap.duration,
							cap.isScreenshot,
							cap.bucketId,
							cap.bucketOwnerId,
							cap.bucketOrganizationId,
							cap.storageIntegrationId,
							cap.storageIntegrationOwnerId,
							cap.storageIntegrationOrganizationId,
							cap.uploadVideoId,
						],
					]
				: [],
		};
	}
	if (sql.includes("from `organizations`")) {
		return {
			rows: mocks.organizations.map((organization) => [
				organization.id,
				organization.name,
				organization.ownerId,
				organization.memberRole,
			]),
		};
	}
	if (sql.startsWith("select `source`, `source_id` from `imported_videos`")) {
		return {
			rows: mocks.imports.map((imported) => [
				imported.source,
				imported.sourceId,
			]),
		};
	}
	if (sql.startsWith("select `id` from `imported_videos`")) {
		return { rows: mocks.targetHasImport ? [["other-cap"]] : [] };
	}
	throw new Error(`Unexpected query: ${sql}`);
}

function writes() {
	return mocks.query.mock.calls
		.filter(([, , method]) => method === "execute")
		.map(([sql, params]) => ({
			sql: sql as string,
			params: params as unknown[],
		}));
}

beforeEach(() => {
	mocks.query.mockReset();
	mocks.query.mockImplementation(async (sql, params, method) =>
		reply(sql, params, method),
	);
	mocks.freePlanFit.mockReset();
	mocks.freePlanFit.mockResolvedValue("fits");
	mocks.revalidatePath.mockReset();
	mocks.user = { id: owner };
	mocks.cap = capRow();
	mocks.organizations = [
		{ id: source, name: "Studio A", ownerId: owner, memberRole: null },
		{ id: target, name: "Studio B", ownerId: "someone", memberRole: "member" },
	];
	mocks.imports = [];
	mocks.targetHasImport = false;
	mocks.updatedVideos = 1;
});

describe("moveCapToOrganization", () => {
	it("moves the Cap and takes it out of the old organization's library and spaces", async () => {
		const result = await moveCapToOrganization({
			videoId,
			organizationId: target,
		});

		expect(result).toEqual({ success: true, organizationName: "Studio B" });
		const [update, sharedDelete, spaceDelete, ...rest] = writes();
		expect(rest).toEqual([]);

		expect(update?.sql).toMatch(
			/^update `videos` set `orgId` = \?, `folderId` = \?/,
		);
		expect(update?.sql).toContain(
			"not exists (select `video_id` from `video_uploads`",
		);
		expect(update?.params.slice(0, 2)).toEqual([target, null]);
		expect(update?.params).toEqual(
			expect.arrayContaining([videoId, owner, source]),
		);

		expect(sharedDelete?.sql).toMatch(/^delete from `shared_videos`/);
		expect(sharedDelete?.params).toEqual([videoId, source]);

		expect(spaceDelete?.sql).toMatch(/^delete from `space_videos`/);
		expect(spaceDelete?.sql).toContain(
			"in (select `id` from `spaces` where `spaces`.`organizationId` = ?)",
		);
		expect(spaceDelete?.params).toEqual([videoId, source]);

		expect(mocks.revalidatePath).toHaveBeenCalledWith(`/s/${videoId}`);
		expect(mocks.freePlanFit).toHaveBeenCalledWith(
			expect.objectContaining({
				id: videoId,
				orgId: target,
				createdAt: new Date("2026-11-30T10:00:00.000Z"),
				duration: 400,
				isScreenshot: false,
			}),
		);
	});

	it("carries a Loom import record over to the new organization", async () => {
		mocks.imports = [{ source: "loom", sourceId: "loom-1" }];

		await moveCapToOrganization({ videoId, organizationId: target });

		const importWrite = writes().at(-1);
		expect(importWrite?.sql).toMatch(
			/^update `imported_videos` set `orgId` = \?/,
		);
		expect(importWrite?.params).toEqual([target, source, "loom", "loom-1"]);
	});

	it("drops the old Loom import record when the new organization already imported that video", async () => {
		mocks.imports = [{ source: "loom", sourceId: "loom-1" }];
		mocks.targetHasImport = true;

		await moveCapToOrganization({ videoId, organizationId: target });

		const importWrite = writes().at(-1);
		expect(importWrite?.sql).toMatch(/^delete from `imported_videos`/);
		expect(importWrite?.params).toEqual([source, "loom", "loom-1"]);
	});

	it("stops when the Cap changed before the move landed", async () => {
		mocks.updatedVideos = 0;

		const result = await moveCapToOrganization({
			videoId,
			organizationId: target,
		});

		expect(result).toEqual({
			success: false,
			error: "This Cap changed while it was being moved. Try again.",
		});
		expect(writes()).toHaveLength(1);
		expect(mocks.revalidatePath).not.toHaveBeenCalled();
	});

	it.each([
		[
			"a signed-out request",
			() => {
				mocks.user = null;
			},
			"Sign in to move this Cap",
		],
		[
			"someone else's Cap",
			() => {
				mocks.cap = null;
			},
			"Cap not found",
		],
		[
			"an organization the owner isn't in",
			() => {
				mocks.organizations = mocks.organizations.filter(
					(organization) => organization.id !== target,
				);
			},
			"You aren't a member of that organization",
		],
		[
			"a membership with an unknown role",
			() => {
				mocks.organizations = mocks.organizations.map((organization) =>
					organization.id === target
						? { ...organization, memberRole: "guest" }
						: organization,
				);
			},
			"You aren't a member of that organization",
		],
		[
			"a Cap that is still uploading",
			() => {
				mocks.cap = capRow({ uploadVideoId: videoId });
			},
			"Wait for this Cap to finish uploading and processing",
		],
		[
			"a Cap in the old organization's own bucket",
			() => {
				mocks.cap = capRow({
					bucketId: "bucket",
					bucketOwnerId: "admin",
					bucketOrganizationId: source,
				});
			},
			"This Cap is stored in its organization's own storage, so it can't leave that organization",
		],
		[
			"a Cap the free plan would hold in the new organization",
			() => {
				mocks.freePlanFit.mockResolvedValue("over");
			},
			"This Cap is longer than the free plan allows, and Studio B isn't on Cap Pro",
		],
		[
			"a Cap of unknown length for an organization without Pro",
			() => {
				mocks.freePlanFit.mockResolvedValue("unknown");
			},
			"This Cap's length isn't known, and Studio B isn't on Cap Pro",
		],
	])("refuses %s without writing anything", async (_label, arrange, error) => {
		arrange();

		const result = await moveCapToOrganization({
			videoId,
			organizationId: target,
		});

		expect(result).toEqual({ success: false, error });
		expect(writes()).toEqual([]);
	});

	it("refuses ids that aren't strings before querying", async () => {
		const result = await moveCapToOrganization({
			videoId,
			organizationId: { id: target } as unknown as typeof target,
		});

		expect(result).toEqual({
			success: false,
			error: "Choose a Cap and an organization",
		});
		expect(mocks.query).not.toHaveBeenCalled();
	});

	it("lets a screenshot move while its upload row is still there", async () => {
		mocks.cap = capRow({ isScreenshot: true, uploadVideoId: videoId });

		const result = await moveCapToOrganization({
			videoId,
			organizationId: target,
		});

		expect(result.success).toBe(true);
		expect(writes()[0]?.sql).not.toContain("video_uploads");
		expect(mocks.freePlanFit).toHaveBeenCalledWith(
			expect.objectContaining({ isScreenshot: true }),
		);
	});
});

describe("getCapOrganizationMoveOptions", () => {
	it("lists the owner's other organizations", async () => {
		const options = await getCapOrganizationMoveOptions(videoId);

		expect(options).toEqual({
			currentOrganizationId: source,
			currentOrganizationName: "Studio A",
			blockedReason: null,
			destinations: [{ id: target, name: "Studio B", blockedReason: null }],
		});
		const organizationsQuery = mocks.query.mock.calls.find(([sql]) =>
			(sql as string).includes("from `organizations`"),
		);
		expect(organizationsQuery?.[0]).toContain(
			"`organizations`.`tombstoneAt` is null",
		);
	});

	it("explains once when the Cap is still uploading", async () => {
		mocks.cap = capRow({ uploadVideoId: videoId });

		const options = await getCapOrganizationMoveOptions(videoId);

		expect(options?.blockedReason).toBe(
			"Wait for this Cap to finish uploading and processing",
		);
		expect(options?.destinations).toEqual([
			{ id: target, name: "Studio B", blockedReason: null },
		]);
		expect(mocks.freePlanFit).not.toHaveBeenCalled();
	});

	it("marks an organization the free plan would hold the Cap in", async () => {
		mocks.freePlanFit.mockResolvedValue("over");

		const options = await getCapOrganizationMoveOptions(videoId);

		expect(options?.destinations).toEqual([
			{
				id: target,
				name: "Studio B",
				blockedReason:
					"This Cap is longer than the free plan allows, and Studio B isn't on Cap Pro",
			},
		]);
	});

	it("returns nothing for a Cap the viewer doesn't own", async () => {
		mocks.cap = null;

		expect(await getCapOrganizationMoveOptions(videoId)).toBeNull();
	});
});
