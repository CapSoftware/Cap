import { Folder, Organisation, Space, Video } from "@cap/web-domain";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { addVideosToFolder } from "@/actions/folders/add-videos";
import { removeVideosFromFolder } from "@/actions/folders/remove-videos";
import { addVideosToOrganization } from "@/actions/organizations/add-videos";
import { removeVideosFromOrganization } from "@/actions/organizations/remove-videos";
import { addVideosToSpace } from "@/actions/spaces/add-videos";

const mocks = vi.hoisted(() => ({
	query: vi.fn(),
	user: vi.fn(),
	organizationAccess: vi.fn(),
	settingsManager: vi.fn(),
	spaceAccess: vi.fn(),
}));

vi.mock("@cap/database", async () => {
	const { drizzle } = await import("drizzle-orm/mysql-proxy");
	return { db: () => drizzle(mocks.query) };
});
vi.mock("@cap/database/auth/session", () => ({ getCurrentUser: mocks.user }));
vi.mock("@/actions/organization/authorization", () => ({
	getOrganizationAccess: mocks.organizationAccess,
	requireOrganizationSettingsManager: mocks.settingsManager,
}));
vi.mock("@/actions/organization/space-authorization", () => ({
	getSpaceAccess: mocks.spaceAccess,
}));
vi.mock("next/cache", () => ({ revalidatePath: vi.fn() }));

const orgId = Organisation.OrganisationId.make("org-1");
const spaceId = Space.SpaceId.make("space-1");
const folderId = Folder.FolderId.make("folder-1");
const videoIds = [Video.VideoId.make("video-1")];

const actions = [
	{
		name: "adding videos to a space",
		run: () => addVideosToSpace(spaceId, videoIds),
		fallback: "Failed to add videos to space",
	},
	{
		name: "adding videos to a folder",
		run: () => addVideosToFolder(folderId, videoIds, spaceId),
		fallback: "Failed to add videos to folder",
	},
	{
		name: "removing videos from a folder",
		run: () => removeVideosFromFolder(folderId, videoIds, spaceId),
		fallback: "Failed to remove videos from folder",
	},
	{
		name: "adding videos to an organization",
		run: () => addVideosToOrganization(orgId, videoIds),
		fallback: "Failed to add videos to organization",
	},
	{
		name: "removing videos from an organization",
		run: () => removeVideosFromOrganization(orgId, videoIds),
		fallback: "Failed to remove videos from organization",
	},
];

beforeEach(() => {
	vi.spyOn(console, "error").mockImplementation(() => {});
	mocks.query.mockReset();
	mocks.query.mockRejectedValue(new Error("connection lost"));
	mocks.user.mockResolvedValue({ id: "owner", activeOrganizationId: orgId });
	mocks.organizationAccess.mockResolvedValue({
		id: orgId,
		ownerId: "owner",
		memberId: "member-1",
		role: "owner",
	});
	mocks.settingsManager.mockResolvedValue({ id: orgId, role: "owner" });
	mocks.spaceAccess.mockResolvedValue({ canManage: true });
});

describe.each(actions)("$name", ({ run, fallback }) => {
	it("keeps a database failure out of the message the user sees", async () => {
		const result = await run();

		expect(mocks.query).toHaveBeenCalled();
		expect(result).toEqual({ success: false, error: fallback });
	});

	it("still says why when the caller is signed out", async () => {
		mocks.user.mockResolvedValue(null);

		await expect(run()).resolves.toEqual({
			success: false,
			error: "Unauthorized",
		});
	});
});

it("still shows a permission reason that is not a database failure", async () => {
	mocks.settingsManager.mockRejectedValue(
		new Error("Only admins and owners can manage organization settings"),
	);

	await expect(addVideosToSpace(orgId, videoIds)).resolves.toEqual({
		success: false,
		error: "Only admins and owners can manage organization settings",
	});
});
