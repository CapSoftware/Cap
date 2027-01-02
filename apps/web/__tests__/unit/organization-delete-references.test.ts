import { CurrentUser, Organisation, User } from "@cap/web-domain";
import type { SQL } from "drizzle-orm";
import { MySqlDialect } from "drizzle-orm/mysql-core";
import { Effect, Layer, Option } from "effect";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { Database } from "../../../../packages/web-backend/src/Database";
import { ImageUploads } from "../../../../packages/web-backend/src/ImageUploads";
import { Organisations } from "../../../../packages/web-backend/src/Organisations";
import { OrganisationsPolicy } from "../../../../packages/web-backend/src/Organisations/OrganisationsPolicy";
import { S3Buckets } from "../../../../packages/web-backend/src/S3Buckets";
import { Tinybird } from "../../../../packages/web-backend/src/Tinybird";

const mocks = vi.hoisted(() => ({
	begin: vi.fn(),
	listObjects: vi.fn(),
	selectRows: [] as unknown[][],
	selectLog: [] as { locked: boolean }[],
	updates: [] as { values: Record<string, unknown>; condition: SQL }[],
}));

vi.mock("../../../../packages/web-backend/src/Database", async () => {
	const { Effect } = await import("effect");
	const { DatabaseError } = await import("@cap/web-domain");
	function select() {
		const entry = { locked: false };
		mocks.selectLog.push(entry);
		const query = Object.assign(
			Promise.resolve(mocks.selectRows.shift() ?? []),
			{
				from: () => query,
				innerJoin: () => query,
				leftJoin: () => query,
				where: () => query,
				orderBy: () => query,
				limit: () => query,
				for: () => {
					entry.locked = true;
					return query;
				},
			},
		);
		return query;
	}
	const database = {
		select,
		delete: () => ({ where: async () => undefined }),
		update: () => ({
			set: (values: Record<string, unknown>) => ({
				where: async (condition: SQL) => {
					mocks.updates.push({ values, condition });
				},
			}),
		}),
	};
	const client = {
		...database,
		transaction: async <T>(callback: (tx: typeof database) => Promise<T>) => {
			mocks.begin();
			return callback(database);
		},
	};
	class Database extends Effect.Service<Database>()("Database", {
		succeed: {
			use: <T>(callback: (db: typeof client) => Promise<T>) =>
				Effect.tryPromise({
					try: () => callback(client),
					catch: (cause) => new DatabaseError({ cause }),
				}),
		},
	}) {}
	return { Database };
});

vi.mock("../../../../packages/web-backend/src/ImageUploads", async () => {
	const { Effect } = await import("effect");
	class ImageUploads extends Effect.Service<ImageUploads>()("ImageUploads", {
		succeed: {},
	}) {}
	return { ImageUploads };
});

vi.mock(
	"../../../../packages/web-backend/src/Organisations/OrganisationsPolicy",
	async () => {
		const { Effect } = await import("effect");
		class OrganisationsPolicy extends Effect.Service<OrganisationsPolicy>()(
			"OrganisationsPolicy",
			{ succeed: { isOwner: () => Effect.void } },
		) {}
		return { OrganisationsPolicy };
	},
);

vi.mock("../../../../packages/web-backend/src/S3Buckets", async () => {
	const { Effect } = await import("effect");
	class S3Buckets extends Effect.Service<S3Buckets>()("S3Buckets", {
		succeed: {
			getBucketAccess: () =>
				Effect.succeed([
					{
						listObjects: () => {
							mocks.listObjects();
							return Effect.succeed({ Contents: [] });
						},
					},
				]),
		},
	}) {}
	return { S3Buckets };
});

vi.mock("../../../../packages/web-backend/src/Tinybird", async () => {
	const { Effect } = await import("effect");
	class Tinybird extends Effect.Service<Tinybird>()("Tinybird", {
		succeed: { deleteData: () => Effect.void },
	}) {}
	return { Tinybird };
});

const deletedOrgId = Organisation.OrganisationId.make("deleted");

async function deleteOrganization(fallback: string | null = "remaining") {
	mocks.selectRows = [
		[{ id: deletedOrgId, ownerId: "owner" }],
		[],
		[{ userId: "member", hasProSeat: false }],
		[],
		[],
		fallback ? [{ id: fallback }] : [],
		fallback ? [{ id: fallback }] : [],
	];
	await Effect.runPromise(
		Effect.flatMap(Organisations, (organizations) =>
			organizations.softDelete(deletedOrgId),
		).pipe(
			Effect.provide(
				Organisations.Default.pipe(
					Layer.provide(
						Layer.mergeAll(
							Database.Default,
							ImageUploads.Default,
							OrganisationsPolicy.Default,
							S3Buckets.Default,
							Tinybird.Default,
						),
					),
				),
			),
			Effect.provideService(CurrentUser, {
				id: User.UserId.make("owner"),
				email: "owner@example.com",
				activeOrganizationId: deletedOrgId,
				iconUrlOrKey: Option.none(),
			}),
		),
	);
}

describe("organization deletion references", () => {
	beforeEach(() => {
		mocks.begin.mockReset();
		mocks.listObjects.mockClear();
		mocks.selectLog = [];
		mocks.updates = [];
	});

	it.each(["ER_LOCK_DEADLOCK", "ER_LOCK_WAIT_TIMEOUT"])(
		"retries only the transaction after %s",
		async (code) => {
			mocks.begin.mockImplementationOnce(() => {
				throw new Error("Query failed", {
					cause: Object.assign(new Error("Lock conflict"), { code }),
				});
			});

			await deleteOrganization();

			expect(mocks.begin).toHaveBeenCalledTimes(2);
			expect(mocks.listObjects).toHaveBeenCalledTimes(1);
		},
	);

	it("stops after three retries when the lock conflict persists", async () => {
		mocks.begin.mockImplementation(() => {
			throw Object.assign(new Error("Deadlock"), { code: "ER_LOCK_DEADLOCK" });
		});

		await expect(deleteOrganization()).rejects.toThrow();
		expect(mocks.begin).toHaveBeenCalledTimes(4);
		expect(mocks.listObjects).toHaveBeenCalledTimes(1);
	});

	it("does not retry an uncertain commit", async () => {
		mocks.begin.mockImplementationOnce(() => {
			throw Object.assign(new Error("Connection lost"), { code: "ECONNRESET" });
		});

		await expect(deleteOrganization()).rejects.toThrow();
		expect(mocks.begin).toHaveBeenCalledTimes(1);
	});

	it.each(["activeOrganizationId", "defaultOrgId"])(
		"only rewrites %s when it refers to the deleted organization",
		async (field) => {
			await deleteOrganization();

			const updates = mocks.updates.filter(({ values }) => field in values);
			expect(updates).toHaveLength(2);
			for (const { condition } of updates) {
				const query = new MySqlDialect().sqlToQuery(condition);
				expect(query.sql).toBe(
					`(\`users\`.\`id\` = ? and \`users\`.\`${field}\` = ?)`,
				);
				expect(query.params[1]).toBe(deletedOrgId);
			}
		},
	);

	it("replaces both references for the owner and other members", async () => {
		await deleteOrganization();

		for (const userId of ["owner", "member"]) {
			const updates = mocks.updates.filter(
				({ condition }) =>
					new MySqlDialect().sqlToQuery(condition).params[0] === userId,
			);
			expect(Object.assign({}, ...updates.map(({ values }) => values))).toEqual(
				{ activeOrganizationId: "remaining", defaultOrgId: "remaining" },
			);
		}
	});

	it("retains the empty fallback when no organization remains", async () => {
		await deleteOrganization(null);

		expect(
			mocks.updates.every(({ values }) =>
				Object.values(values).every((value) => value === ""),
			),
		).toBe(true);
	});

	it("locks all Pro-seated user rows before the transaction's first plain read", async () => {
		mocks.selectRows = [
			[{ id: deletedOrgId, ownerId: "owner" }],
			[],
			[
				{ userId: "user-b", hasProSeat: true },
				{ userId: "user-a", hasProSeat: true },
				{ userId: "user-c", hasProSeat: true },
			],
			[{ id: "user-a" }, { id: "user-b" }, { id: "user-c" }],
			[
				{ userId: "user-b", stripeSubscriptionId: "sub_other" },
				{ userId: "user-c", stripeSubscriptionId: null },
			],
			[],
			[],
			[],
			[],
			[],
			[],
		];

		await Effect.runPromise(
			Effect.flatMap(Organisations, (organizations) =>
				organizations.softDelete(deletedOrgId),
			).pipe(
				Effect.provide(
					Organisations.Default.pipe(
						Layer.provide(
							Layer.mergeAll(
								Database.Default,
								ImageUploads.Default,
								OrganisationsPolicy.Default,
								S3Buckets.Default,
								Tinybird.Default,
							),
						),
					),
				),
				Effect.provideService(CurrentUser, {
					id: User.UserId.make("owner"),
					email: "owner@example.com",
					activeOrganizationId: deletedOrgId,
					iconUrlOrKey: Option.none(),
				}),
			),
		);

		// First 2 selects happen outside the transaction (org lookup + video lookup).
		const txSelects = mocks.selectLog.slice(2);
		const firstPlainIndex = txSelects.findIndex((entry) => !entry.locked);
		const lastLockedIndex = txSelects.findLastIndex((entry) => entry.locked);
		expect(firstPlainIndex).toBeGreaterThan(0);
		expect(lastLockedIndex).toBeLessThan(firstPlainIndex);

		const proUpdates = mocks.updates.filter(
			({ values }) => "thirdPartyStripeSubscriptionId" in values,
		);
		expect(proUpdates).toHaveLength(2);
		const cleared = proUpdates.find(
			({ values }) => values.thirdPartyStripeSubscriptionId === null,
		);
		const reassigned = proUpdates.find(
			({ values }) => values.thirdPartyStripeSubscriptionId === "sub_other",
		);
		expect(
			cleared && new MySqlDialect().sqlToQuery(cleared.condition).params,
		).toEqual(["user-a"]);
		expect(
			reassigned && new MySqlDialect().sqlToQuery(reassigned.condition).params,
		).toEqual(["user-b"]);
	});
});
