import { Organisation, Space, Video } from "@cap/web-domain";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { removeVideosFromSpace } from "@/actions/spaces/remove-videos";

const mocks = vi.hoisted(() => ({
	query: vi.fn(),
	user: vi.fn(),
	spaceAccess: vi.fn(),
	settingsManager: vi.fn(),
}));

vi.mock("@cap/database", async () => {
	const { drizzle } = await import("drizzle-orm/mysql-proxy");
	return { db: () => drizzle(mocks.query) };
});
vi.mock("@cap/database/auth/session", () => ({ getCurrentUser: mocks.user }));
vi.mock("@/actions/organization/authorization", () => ({
	requireOrganizationSettingsManager: mocks.settingsManager,
}));
vi.mock("@/actions/organization/space-authorization", () => ({
	getSpaceAccess: mocks.spaceAccess,
}));
vi.mock("next/cache", () => ({ revalidatePath: vi.fn() }));

const spaceId = Space.SpaceId.make("space-1");
const videoId = Video.VideoId.make("video-1");
const orgId = Organisation.OrganisationId.make("org-1");
let logged: ReturnType<typeof vi.spyOn>;

beforeEach(() => {
	logged?.mockRestore();
	logged = vi.spyOn(console, "error").mockImplementation(() => {});
	mocks.query.mockReset();
	mocks.settingsManager.mockReset();
	mocks.settingsManager.mockResolvedValue(undefined);
	mocks.user.mockResolvedValue({ id: "owner", activeOrganizationId: orgId });
	mocks.spaceAccess.mockReset();
	mocks.spaceAccess.mockResolvedValue({ canManage: true });
	mocks.query.mockImplementation(async (query: string) =>
		query.startsWith("select")
			? { rows: [[videoId]] }
			: { rows: [{ affectedRows: 1 }] },
	);
});

describe("removing videos from a space", () => {
	it("returns the reason as error when the user cannot manage the space", async () => {
		mocks.spaceAccess.mockResolvedValue({ canManage: false });

		await expect(
			removeVideosFromSpace(spaceId, [videoId]),
		).resolves.toMatchObject({
			success: false,
			error: "You don't have permission to remove videos from this space",
		});
		expect(mocks.query).not.toHaveBeenCalled();
	});

	it("returns the reason as error when none of the videos are the user's", async () => {
		mocks.query.mockImplementation(async () => ({ rows: [] }));

		await expect(
			removeVideosFromSpace(spaceId, [videoId]),
		).resolves.toMatchObject({
			success: false,
			error: "No valid videos found",
		});
	});

	it("returns the reason when the user cannot manage the organization", async () => {
		mocks.settingsManager.mockRejectedValue(
			new Error("Only admins and owners can manage organization settings"),
		);

		await expect(
			removeVideosFromSpace(orgId, [videoId]),
		).resolves.toMatchObject({
			success: false,
			error: "Only admins and owners can manage organization settings",
		});
		expect(mocks.query).not.toHaveBeenCalled();
	});

	it("keeps other server errors out of the message the user sees", async () => {
		mocks.spaceAccess.mockRejectedValue(new Error("internal lookup detail"));

		await expect(removeVideosFromSpace(spaceId, [videoId])).resolves.toEqual({
			success: false,
			error: "Failed to remove videos from space",
		});
	});

	it("keeps database failures out of the message the user sees", async () => {
		mocks.query.mockImplementation(async (query: string) => {
			if (query.startsWith("select")) return { rows: [[videoId]] };
			throw new Error("connection lost");
		});

		const result = await removeVideosFromSpace(spaceId, [videoId]);

		expect(result).toEqual({
			success: false,
			error: "Failed to remove videos from space",
		});
		expect(logged).toHaveBeenCalled();
	});

	it("still removes the videos and reports the count", async () => {
		await expect(
			removeVideosFromSpace(spaceId, [videoId]),
		).resolves.toMatchObject({ success: true, deletedCount: 1 });

		const remove = mocks.query.mock.calls.find(([query]) =>
			String(query).startsWith("delete from `space_videos`"),
		);
		expect(remove?.[1]).toEqual([spaceId, videoId]);
	});
});
