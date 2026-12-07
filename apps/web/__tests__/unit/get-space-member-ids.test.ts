import { Space } from "@cap/web-domain";
import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	user: vi.fn(),
	access: vi.fn(),
	query: vi.fn(),
}));

vi.mock("@cap/database", async () => {
	const { drizzle } = await import("drizzle-orm/mysql-proxy");
	return { db: () => drizzle(mocks.query) };
});
vi.mock("@cap/database/auth/session", () => ({ getCurrentUser: mocks.user }));
vi.mock("@/actions/organization/space-authorization", () => ({
	getSpaceAccess: mocks.access,
}));

import { getSpaceMemberIds } from "@/actions/organization/get-space-member-ids";

const spaceId = Space.SpaceId.make("space-1");

describe("getSpaceMemberIds", () => {
	beforeEach(() => {
		mocks.user.mockReset();
		mocks.access.mockReset();
		mocks.query.mockReset();
	});

	it("returns the space's workspace-backed members to its manager", async () => {
		mocks.user.mockResolvedValue({ id: "user-1" });
		mocks.access.mockResolvedValue({ canManage: true });
		mocks.query.mockResolvedValue({ rows: [["user-1"], ["user-2"]] });

		await expect(getSpaceMemberIds(spaceId)).resolves.toEqual([
			"user-1",
			"user-2",
		]);
		expect(mocks.access).toHaveBeenCalledWith("user-1", spaceId);
		expect(mocks.query).toHaveBeenCalledTimes(1);
		expect(mocks.query).toHaveBeenCalledWith(
			expect.stringContaining(
				"`organizations`.`id` = `spaces`.`organizationId` and `organizations`.`tombstoneAt` is null",
			),
			[spaceId],
			expect.anything(),
		);
		expect(mocks.query.mock.calls[0]?.[0]).toContain(
			"(`organizations`.`ownerId` = `space_members`.`userId` or `organization_members`.`userId` = `space_members`.`userId`)",
		);
	});

	it("returns nothing to a member who cannot manage the space", async () => {
		mocks.user.mockResolvedValue({ id: "user-3" });
		mocks.access.mockResolvedValue({ canManage: false });

		await expect(getSpaceMemberIds(spaceId)).resolves.toBeNull();
		expect(mocks.query).not.toHaveBeenCalled();
	});

	it("returns nothing without access or a signed-in user", async () => {
		mocks.user.mockResolvedValue({ id: "user-4" });
		mocks.access.mockResolvedValue(null);
		await expect(getSpaceMemberIds(spaceId)).resolves.toBeNull();

		mocks.user.mockResolvedValue(null);
		await expect(getSpaceMemberIds(spaceId)).resolves.toBeNull();
		expect(mocks.query).not.toHaveBeenCalled();
	});
});
