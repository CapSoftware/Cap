import type { SQL } from "drizzle-orm";
import { MySqlDialect } from "drizzle-orm/mysql-core";
import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	user: vi.fn(),
	select: vi.fn(),
	set: vi.fn(),
	where: vi.fn(),
}));

vi.mock("@cap/database", () => ({
	db: () => ({
		select: () => ({ from: () => ({ where: mocks.select }) }),
		update: () => ({
			set: (values: unknown) => {
				mocks.set(values);
				return { where: mocks.where };
			},
		}),
	}),
}));
vi.mock("@cap/database/auth/session", () => ({ getCurrentUser: mocks.user }));
vi.mock("next/cache", () => ({ revalidatePath: vi.fn() }));

import { editDate } from "@/actions/videos/edit-date";

const videoId = "video" as Parameters<typeof editDate>[0];

describe("editDate", () => {
	beforeEach(() => {
		vi.clearAllMocks();
		mocks.user.mockResolvedValue({ id: "owner" });
		mocks.select.mockResolvedValue([
			{ id: videoId, ownerId: "owner", metadata: { summary: "Old summary" } },
		]);
	});

	it("writes only the date and leaves the other metadata to the database", async () => {
		await expect(editDate(videoId, "2026-01-02T03:04:05Z")).resolves.toEqual({
			success: true,
		});
		const [values] = mocks.set.mock.calls[0] ?? [];
		const query = new MySqlDialect().sqlToQuery(values.metadata as SQL);
		expect(query.sql).toBe(
			"JSON_SET(COALESCE(`videos`.`metadata`, JSON_OBJECT()), '$.customCreatedAt', ?)",
		);
		expect(query.params).toEqual(["2026-01-02T03:04:05.000Z"]);
	});

	it.each([
		["a date in the future", "2999-01-01T00:00:00Z", "owner"],
		["a video of somebody else", "2026-01-02T03:04:05Z", "someone"],
	])("refuses %s", async (_name, date, ownerId) => {
		mocks.select.mockResolvedValue([{ id: videoId, ownerId, metadata: null }]);
		await expect(editDate(videoId, date)).rejects.toThrow();
		expect(mocks.set).not.toHaveBeenCalled();
	});
});
