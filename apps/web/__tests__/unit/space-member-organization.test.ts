import { Space, User } from "@cap/web-domain";
import { getTableName, type SQL } from "drizzle-orm";
import { MySqlDialect, type MySqlTable } from "drizzle-orm/mysql-core";
import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	user: vi.fn(),
	spaceAccess: vi.fn(),
	organizationAccess: vi.fn(),
	select: vi.fn(),
	insert: vi.fn(),
	update: vi.fn(),
	delete: vi.fn(),
	transaction: vi.fn(),
}));
vi.mock("@cap/database", () => ({ db: () => mocks }));
vi.mock("@cap/database/auth/session", () => ({ getCurrentUser: mocks.user }));
vi.mock("@cap/database/crypto", () => ({
	hashPassword: async (value: string) => `hashed:${value}`,
}));
vi.mock("@cap/utils", () => ({ userIsPro: () => true }));
vi.mock("@cap/web-backend", () => ({ S3Buckets: {} }));
vi.mock("@/lib/server", () => ({ runPromise: vi.fn() }));
vi.mock("@/lib/org-pro", () => ({ isOrganizationOwnerPro: async () => true }));
vi.mock("@/actions/organization/upload-space-icon", () => ({
	uploadSpaceIcon: vi.fn(),
}));
vi.mock("@/actions/organization/space-authorization", () => ({
	getSpaceAccess: mocks.spaceAccess,
	requireSpaceManager: mocks.spaceAccess,
}));
vi.mock("next/cache", () => ({ revalidatePath: vi.fn() }));
vi.mock("@/actions/organization/authorization", async (importOriginal) => ({
	...(await importOriginal<
		typeof import("@/actions/organization/authorization")
	>()),
	getOrganizationAccess: mocks.organizationAccess,
}));

import { createSpace } from "@/actions/organization/create-space";
import { updateSpace } from "@/actions/organization/update-space";
import { setSpaceMembers } from "@/app/(org)/dashboard/spaces/[spaceId]/actions";

const dialect = new MySqlDialect();
let organizationMemberships: { organizationId: string; userId: string }[];
let existingSpaceMembers: { userId: string; role: string }[];
let lockCalls: Array<{
	executor: "db" | "tx";
	table: string;
	lock: string;
}>;
let spaceMemberWrites: Array<{
	executor: "db" | "tx";
	operation: "delete" | "insert";
}>;
const insertedMembers: { userId: string; role: string }[] = [];

function memberForm(entries: Record<string, string | string[]>) {
	const formData = new FormData();
	for (const [key, value] of Object.entries(entries)) {
		for (const item of Array.isArray(value) ? value : [value]) {
			formData.append(key, item);
		}
	}
	return formData;
}

function insertedUserRoles() {
	return insertedMembers
		.map(({ userId, role }) => ({ userId, role }))
		.sort((a, b) => a.userId.localeCompare(b.userId));
}

beforeEach(() => {
	insertedMembers.length = 0;
	existingSpaceMembers = [];
	lockCalls = [];
	spaceMemberWrites = [];
	organizationMemberships = [
		{ organizationId: "org-1", userId: "creator" },
		{ organizationId: "org-1", userId: "teammate" },
		{ organizationId: "org-2", userId: "outsider-user-1" },
	];
	mocks.user.mockResolvedValue({
		id: "creator",
		activeOrganizationId: "org-1",
	});
	mocks.spaceAccess.mockResolvedValue({
		spaceId: "space-1",
		organizationId: "org-1",
		organizationOwnerId: "org-owner",
		createdById: "creator",
		canManage: true,
	});
	const makeSelect = (executor: "db" | "tx") => () => {
		let table = "";
		let params: unknown[] = [];
		const rows = () => {
			if (table === "organization_members")
				return organizationMemberships
					.filter(
						(membership) =>
							params.includes(membership.organizationId) &&
							params.includes(membership.userId),
					)
					.map(({ userId }) => ({ userId }));
			if (table === "organizations")
				return [{ id: "org-1", ownerId: "org-owner" }];
			if (table === "spaces") {
				if (params.includes("space-1"))
					return [
						{
							createdById: "creator",
							organizationId: "org-1",
							settings: null,
							public: false,
						},
					];
				return [];
			}
			if (table === "space_members") return existingSpaceMembers;
			return [];
		};
		const query = Object.assign(
			Promise.resolve().then(() => rows()),
			{
				from(value: MySqlTable) {
					table = getTableName(value);
					return query;
				},
				where(filter: SQL) {
					params = dialect.sqlToQuery(filter).params;
					return query;
				},
				limit: () => query,
				for: (lock: string) => {
					lockCalls.push({ executor, table, lock });
					return query;
				},
			},
		);
		return query;
	};
	const makeInsert = (executor: "db" | "tx") => (table: MySqlTable) => ({
		values: async (values: unknown) => {
			if (getTableName(table) !== "space_members") return;
			spaceMemberWrites.push({ executor, operation: "insert" });
			const list = Array.isArray(values) ? values : [values];
			insertedMembers.push(...(list as { userId: string; role: string }[]));
		},
	});
	const makeDelete = (executor: "db" | "tx") => (table: MySqlTable) => ({
		where: async () => {
			if (getTableName(table) === "space_members") {
				spaceMemberWrites.push({ executor, operation: "delete" });
			}
		},
	});
	mocks.select.mockImplementation(makeSelect("db"));
	mocks.insert.mockImplementation(makeInsert("db"));
	mocks.update.mockImplementation(() => ({
		set: () => ({ where: async () => undefined }),
	}));
	mocks.delete.mockImplementation(makeDelete("db"));
	const txMocks = {
		select: vi.fn(makeSelect("tx")),
		insert: vi.fn(makeInsert("tx")),
		update: vi.fn(() => ({
			set: () => ({ where: async () => undefined }),
		})),
		delete: vi.fn(makeDelete("tx")),
	};
	mocks.transaction.mockImplementation(
		async (callback: (tx: typeof txMocks) => Promise<unknown>) =>
			callback(txMocks),
	);
	mocks.organizationAccess.mockResolvedValue({ role: "member" });
});

describe("creating a space with members", () => {
	it("adds only organization members and keeps the creator as admin", async () => {
		const result = await createSpace(
			memberForm({
				name: "Sales",
				"members[]": ["teammate", "outsider-user-1"],
			}),
		);

		expect(result).toMatchObject({ success: true });
		expect(insertedUserRoles()).toEqual([
			{ userId: "creator", role: "admin" },
			{ userId: "teammate", role: "member" },
		]);
	});

	it("still creates the space when a member id is malformed", async () => {
		const result = await createSpace(
			memberForm({
				name: "Sales",
				"members[]": ["teammate", "x".repeat(64)],
			}),
		);

		expect(result).toMatchObject({ success: true });
		expect(insertedUserRoles()).toEqual([
			{ userId: "creator", role: "admin" },
			{ userId: "teammate", role: "member" },
		]);
	});

	it("refuses a caller who is no longer in the active organization", async () => {
		mocks.organizationAccess.mockResolvedValue(null);

		const result = await createSpace(memberForm({ name: "Sales" }));

		expect(result).toMatchObject({ success: false });
		expect(mocks.organizationAccess).toHaveBeenCalledWith("creator", "org-1");
		expect(mocks.insert).not.toHaveBeenCalled();
		expect(mocks.transaction).not.toHaveBeenCalled();
	});

	it("adds the creator as admin when no members are submitted", async () => {
		const result = await createSpace(memberForm({ name: "Sales" }));

		expect(result).toMatchObject({ success: true });
		expect(insertedUserRoles()).toEqual([{ userId: "creator", role: "admin" }]);
	});

	it("adds the organization owner when they are selected", async () => {
		const result = await createSpace(
			memberForm({ name: "Sales", "members[]": ["org-owner"] }),
		);

		expect(result).toMatchObject({ success: true });
		expect(insertedUserRoles()).toEqual([
			{ userId: "creator", role: "admin" },
			{ userId: "org-owner", role: "member" },
		]);
	});
});

describe("updating a space's members", () => {
	it("keeps only organization members, the creator and existing roles", async () => {
		existingSpaceMembers = [
			{ userId: "creator", role: "admin" },
			{ userId: "teammate", role: "admin" },
		];

		const result = await updateSpace(
			memberForm({
				id: "space-1",
				name: "Sales",
				passwordAction: "keep",
				"members[]": ["teammate", "outsider-user-1"],
			}),
		);

		expect(result).toEqual({ success: true });
		expect(insertedUserRoles()).toEqual([
			{ userId: "creator", role: "admin" },
			{ userId: "teammate", role: "admin" },
		]);
	});

	it("adds newly selected organization members as members", async () => {
		const result = await updateSpace(
			memberForm({
				id: "space-1",
				name: "Sales",
				passwordAction: "keep",
				"members[]": ["teammate", "org-owner"],
			}),
		);

		expect(result).toEqual({ success: true });
		expect(insertedUserRoles()).toEqual([
			{ userId: "creator", role: "admin" },
			{ userId: "org-owner", role: "member" },
			{ userId: "teammate", role: "member" },
		]);
	});

	it("skips empty space_members inserts when the creator was removed and no members are selected", async () => {
		organizationMemberships = [{ organizationId: "org-1", userId: "teammate" }];
		mocks.user.mockResolvedValue({
			id: "org-owner",
			activeOrganizationId: "org-1",
		});
		mocks.insert.mockClear();

		const result = await updateSpace(
			memberForm({
				id: "space-1",
				name: "Sales",
				passwordAction: "keep",
			}),
		);

		expect(result).toEqual({ success: true });
		expect(spaceMemberWrites).toEqual([
			{ executor: "tx", operation: "delete" },
		]);
		expect(insertedUserRoles()).toEqual([]);
	});

	it("locks the space inside the transaction so a concurrent creator removal is observed", async () => {
		mocks.user.mockResolvedValue({
			id: "org-owner",
			activeOrganizationId: "org-1",
		});
		const defaultTransaction = mocks.transaction.getMockImplementation();
		mocks.transaction.mockImplementationOnce(
			async (callback: (tx: unknown) => Promise<unknown>) => {
				organizationMemberships = [
					{ organizationId: "org-1", userId: "teammate" },
				];
				return defaultTransaction?.(callback);
			},
		);

		const result = await updateSpace(
			memberForm({
				id: "space-1",
				name: "Sales",
				passwordAction: "keep",
				"members[]": ["teammate"],
			}),
		);

		expect(result).toEqual({ success: true });
		expect(lockCalls).toEqual([
			{ executor: "tx", table: "spaces", lock: "update" },
		]);
		expect(spaceMemberWrites).toEqual([
			{ executor: "tx", operation: "delete" },
			{ executor: "tx", operation: "insert" },
		]);
		expect(insertedUserRoles()).toEqual([
			{ userId: "teammate", role: "member" },
		]);
	});
});

describe("setting space members from the space page", () => {
	it("does not re-add a removed creator and locks the space in the transaction", async () => {
		mocks.user.mockResolvedValue({
			id: "org-owner",
			activeOrganizationId: "org-1",
		});
		const defaultTransaction = mocks.transaction.getMockImplementation();
		mocks.transaction.mockImplementationOnce(
			async (callback: (tx: unknown) => Promise<unknown>) => {
				organizationMemberships = [
					{ organizationId: "org-1", userId: "teammate" },
				];
				return defaultTransaction?.(callback);
			},
		);

		const result = await setSpaceMembers({
			spaceId: Space.SpaceId.make("space-1"),
			userIds: [User.UserId.make("teammate")],
			role: "member",
		});

		expect(result).toEqual({ success: true, count: 1 });
		expect(lockCalls).toEqual([
			{ executor: "tx", table: "spaces", lock: "update" },
		]);
		expect(spaceMemberWrites).toEqual([
			{ executor: "tx", operation: "delete" },
			{ executor: "tx", operation: "insert" },
		]);
		expect(insertedUserRoles()).toEqual([
			{ userId: "teammate", role: "member" },
		]);
	});

	it("skips empty space_members inserts when the creator was removed and no members are selected", async () => {
		organizationMemberships = [{ organizationId: "org-1", userId: "teammate" }];
		mocks.user.mockResolvedValue({
			id: "org-owner",
			activeOrganizationId: "org-1",
		});

		const result = await setSpaceMembers({
			spaceId: Space.SpaceId.make("space-1"),
			userIds: [],
			role: "member",
		});

		expect(result).toEqual({ success: true, count: 0 });
		expect(spaceMemberWrites).toEqual([
			{ executor: "tx", operation: "delete" },
		]);
		expect(insertedUserRoles()).toEqual([]);
	});

	it("still rejects submitted users outside the organization", async () => {
		await expect(
			setSpaceMembers({
				spaceId: Space.SpaceId.make("space-1"),
				userIds: [User.UserId.make("outsider-user-1")],
				role: "member",
			}),
		).rejects.toThrow("All space members must belong to the organization");
		expect(insertedMembers).toEqual([]);
	});
});

describe("changing space members from the space page", () => {
	it("still rejects the whole request when any id is outside the organization", async () => {
		await expect(
			setSpaceMembers({
				spaceId: Space.SpaceId.make("space-1"),
				userIds: ["teammate", "outsider-user-1"].map((id) =>
					User.UserId.make(id),
				),
				role: "member",
			}),
		).rejects.toThrow("All space members must belong to the organization");
		expect(insertedMembers).toEqual([]);
	});

	it("saves organization members and the organization owner", async () => {
		await expect(
			setSpaceMembers({
				spaceId: Space.SpaceId.make("space-1"),
				userIds: ["teammate", "org-owner"].map((id) => User.UserId.make(id)),
				role: "member",
			}),
		).resolves.toMatchObject({ success: true });
		expect(insertedUserRoles()).toEqual([
			{ userId: "creator", role: "admin" },
			{ userId: "org-owner", role: "member" },
			{ userId: "teammate", role: "member" },
		]);
	});
});

describe("a space creator who has left the organization", () => {
	async function withoutCreator(run: () => Promise<unknown>) {
		const index = organizationMemberships.findIndex(
			(membership) => membership.userId === "creator",
		);
		const [creator] = organizationMemberships.splice(index, 1);
		if (!creator) throw new Error("Missing creator membership");
		try {
			await run();
		} finally {
			organizationMemberships.splice(index, 0, creator);
		}
	}

	it("is not added back when the space settings are saved", async () => {
		await withoutCreator(async () => {
			const result = await updateSpace(
				memberForm({
					id: "space-1",
					name: "Sales",
					passwordAction: "keep",
					"members[]": ["teammate"],
				}),
			);
			expect(result).toEqual({ success: true });
		});
		expect(insertedUserRoles()).toEqual([
			{ userId: "teammate", role: "member" },
		]);
	});

	it("is not added back when the members are saved", async () => {
		await withoutCreator(() =>
			setSpaceMembers({
				spaceId: Space.SpaceId.make("space-1"),
				userIds: [User.UserId.make("teammate")],
				role: "member",
			}),
		);
		expect(insertedUserRoles()).toEqual([
			{ userId: "teammate", role: "member" },
		]);
	});
});
