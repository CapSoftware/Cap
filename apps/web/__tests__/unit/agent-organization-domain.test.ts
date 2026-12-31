import * as Db from "@cap/database/schema";
import { Effect } from "effect";
import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({ checkDomainStatus: vi.fn() }));
const rows: unknown[][] = [];
const updates: Array<{ table: unknown; values: Record<string, unknown> }> = [];

function chain(result: unknown) {
	const builder = Object.assign(Promise.resolve(result), {
		from: () => builder,
		innerJoin: () => builder,
		leftJoin: () => builder,
		where: () => builder,
		limit: () => builder,
		for: () => builder,
	});
	return builder;
}

const fakeDb = {
	select: () => chain(rows.shift() ?? []),
	update: (table: unknown) => ({
		set: (values: Record<string, unknown>) => {
			updates.push({ table, values });
			return chain([{ affectedRows: 1 }]);
		},
	}),
	transaction: (run: (tx: unknown) => Promise<unknown>) => run(fakeDb),
};

vi.mock("@cap/database", () => ({ db: () => fakeDb }));
vi.mock("@cap/web-backend/src/Storage/index", () => ({ Storage: {} }));
vi.mock("@cap/web-backend/src/Organisations/index", () => ({
	Organisations: {},
}));
vi.mock("@/actions/organization/domain-utils", () => ({
	checkDomainStatus: mocks.checkDomainStatus,
	addDomain: async () => ({}),
}));
vi.mock("@/lib/ai-generation-entitlement", () => ({
	isAiGenerationEnabledForUser: () => true,
}));
vi.mock("@/lib/sync-video-storage-names", () => ({}));
vi.mock("@/lib/workflow-runtime", () => ({
	runWorkflowPromise: Effect.runPromise,
}));

import {
	agentCapOperationWorkflow,
	claimOperation,
} from "@/workflows/agent-cap-operation";

beforeEach(() => {
	updates.length = 0;
	mocks.checkDomainStatus.mockReset();
});

function prepare(kind: string) {
	rows.splice(
		0,
		rows.length,
		[
			{
				kind,
				state: "queued",
				payload: { organizationId: "org", domain: "videos.example.com" },
			},
		],
		...(kind === "set_organization_domain" ? [[]] : []),
		[{ userId: "owner", ownerId: "owner", customDomain: "videos.example.com" }],
		[{ customDomain: "videos.example.com" }],
		[],
	);
}

it("rolls back a newly attached hostname if verification cannot finish", async () => {
	prepare("set_organization_domain");
	rows[2] = [
		{ userId: "owner", ownerId: "owner", customDomain: "other.example.com" },
	];
	rows[3] = [];
	const remove = vi.fn().mockResolvedValue(new Response(null, { status: 204 }));
	vi.stubGlobal("fetch", remove);
	try {
		mocks.checkDomainStatus.mockResolvedValue({
			verified: false,
			error: "lookup failed",
		});
		await expect(
			agentCapOperationWorkflow({ operationId: "operation" }),
		).rejects.toThrow("lookup failed");
		expect(remove).toHaveBeenCalledWith(
			expect.stringContaining("/domains/videos.example.com?"),
			expect.objectContaining({ method: "DELETE" }),
		);
	} finally {
		vi.unstubAllGlobals();
	}
});

describe.each(["set_organization_domain", "verify_organization_domain"])(
	"agent %s",
	(kind) => {
		it("leaves the domain unchanged and fails the operation when the lookup fails", async () => {
			prepare(kind);
			mocks.checkDomainStatus.mockResolvedValue({
				verified: false,
				error: "Failed to check domain status",
			});
			await expect(
				agentCapOperationWorkflow({ operationId: "operation" }),
			).rejects.toThrow("Failed to check domain status");
			expect(updates.filter(({ table }) => table === Db.organizations)).toEqual(
				[],
			);
			expect(updates.at(-1)?.values).toMatchObject({
				state: "failed",
				errorMessage: "Failed to check domain status",
			});
		});

		it.each([true, false])(
			"saves the provider's confirmed verification state %s",
			async (verified) => {
				prepare(kind);
				mocks.checkDomainStatus.mockResolvedValue({ verified });
				await agentCapOperationWorkflow({ operationId: "operation" });
				expect(
					updates.find(({ table }) => table === Db.organizations)?.values,
				).toMatchObject({
					customDomain: "videos.example.com",
					domainVerified: verified ? expect.any(Date) : null,
				});
				expect(updates.at(-1)?.values).toMatchObject({ state: "succeeded" });
			},
		);
	},
);

it("does not reuse a hostname while its owner might roll it back", async () => {
	prepare("set_organization_domain");
	rows[1] = [{ id: "other" }];
	await expect(
		agentCapOperationWorkflow({ operationId: "operation" }),
	).rejects.toThrow("Another operation");
	expect(mocks.checkDomainStatus).not.toHaveBeenCalled();
});
it("preserves the verification failure if rollback fails too", async () => {
	prepare("set_organization_domain");
	rows[2] = [{ userId: "owner", ownerId: "owner", customDomain: null }];
	rows[3] = [];
	mocks.checkDomainStatus.mockResolvedValue({
		verified: false,
		error: "lookup failed",
	});
	vi.stubGlobal(
		"fetch",
		vi.fn().mockResolvedValue(new Response(null, { status: 500 })),
	);
	try {
		await expect(
			agentCapOperationWorkflow({ operationId: "operation" }),
		).rejects.toThrow("lookup failed");
	} finally {
		vi.unstubAllGlobals();
	}
});

it("checks the winning claim again after a rolled-back transaction", async () => {
	prepare("set_organization_domain");
	rows[1] = [{ id: "winner" }];
	const deadlock = Object.assign(new Error("Deadlock"), {
		code: "ER_LOCK_DEADLOCK",
	});
	const transaction = vi
		.spyOn(fakeDb, "transaction")
		.mockRejectedValueOnce(new Error("Failed query", { cause: deadlock }));
	await expect(claimOperation("operation")).rejects.toThrow(
		"Another operation is setting this domain",
	);
	expect(transaction).toHaveBeenCalledTimes(2);
	expect(updates).toEqual([]);
});
