import * as Db from "@cap/database/schema";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { domainState } from "@/actions/organization/domain-state";
import { agentCapOperationWorkflow } from "@/workflows/agent-cap-operation";

const mocks = vi.hoisted(() => ({
	lookup: vi.fn(),
	add: vi.fn(),
	check: vi.fn(),
	remove: vi.fn(),
	beforeFinish: vi.fn(),
	afterCommit: vi.fn(),
	retry: false,
}));
vi.mock("@cap/database", () => ({ db: () => database }));
vi.mock("@cap/web-backend/src/Storage/index", () => ({ Storage: {} }));
vi.mock("@cap/web-backend/src/Organisations/index", () => ({
	Organisations: {},
}));
vi.mock("@/actions/organization/domain-utils", () => ({
	checkDomainStatus: mocks.check,
	addDomain: mocks.add,
	getDomainResponse: mocks.lookup,
}));
vi.mock("@/lib/ai-generation-entitlement", () => ({
	isAiGenerationEnabledForUser: () => true,
}));
vi.mock("@/lib/sync-video-storage-names", () => ({
	enqueueVideoStorageNameSync: vi.fn(),
}));
vi.mock("@/lib/workflow-runtime", () => ({ runWorkflowPromise: vi.fn() }));

const host = "one.example.test";
const org = {
	id: "org",
	customDomain: host as string | null,
	metadata: null as unknown,
	domainVerified: null as Date | null,
};
const op = {
	state: "queued",
	kind: "verify_organization_domain",
	payload: {
		organizationId: "org",
		domain: undefined as string | undefined,
		expectedDomain: undefined as unknown,
	},
};
function bindDomain() {
	op.payload.expectedDomain = domainState(org);
}

const run = () => agentCapOperationWorkflow({ operationId: "op" });

function chain(rows: unknown[]) {
	const query = Object.assign(Promise.resolve(rows), {
		where: () => query,
		limit: () => query,
		innerJoin: () => query,
		leftJoin: () => query,
		for: () => query,
	});
	return query;
}

let transactions = 0;
const database = {
	select: (fields?: Record<string, unknown>) => ({
		from: (table: unknown) => {
			if (table === Db.agentApiOperations) {
				if (fields?.ownerId)
					return chain([
						{ ...org, userId: "owner", ownerId: "owner", memberRole: "owner" },
					]);
				return chain([{ ...op }]);
			}
			if (fields && Object.keys(fields).length === 1 && fields.id)
				return chain([]);
			return chain([{ ...org }]);
		},
	}),
	update: (table: unknown) => ({
		set: (values: Record<string, unknown>) => ({
			where: async () => {
				Object.assign(table === Db.organizations ? org : op, values);
				return [{ affectedRows: 1 }];
			},
		}),
	}),
	transaction: async (action: (tx: unknown) => Promise<unknown>) => {
		transactions++;
		if (transactions === 2) mocks.beforeFinish();
		const result = await action(database);
		if (transactions === 2 && mocks.retry) {
			mocks.afterCommit();
			return action(database);
		}
		return result;
	},
};

beforeEach(() => {
	transactions = 0;
	op.state = "queued";
	op.kind = "verify_organization_domain";
	op.payload = {
		organizationId: "org",
		domain: undefined,
		expectedDomain: undefined,
	};
	org.customDomain = host;
	org.metadata = null;
	org.domainVerified = null;
	bindDomain();
	mocks.retry = false;
	mocks.add.mockResolvedValue({ name: host });
	mocks.check.mockResolvedValue({ verified: true });
	mocks.remove.mockResolvedValue(new Response(null, { status: 204 }));
	vi.stubGlobal("fetch", mocks.remove);
});
afterEach(() => {
	vi.unstubAllGlobals();
});

describe("organization domain workflow", () => {
	it.each([null, { theme: "dark" }, { customDomainRevision: "v1" }])(
		"guards the previous attachment for %j",
		async (metadata) => {
			org.metadata = metadata;
			bindDomain();
			mocks.beforeFinish.mockImplementation(() => {
				org.metadata = { customDomainRevision: "reattached" };
			});
			await expect(run()).rejects.toThrow("Organization domain changed");
			expect(org.domainVerified).toBeNull();
			expect(op.state).toBe("failed");
		},
	);
	it.each(["remove_organization_domain", "verify_organization_domain"])(
		"protects a first attach during the empty %s path",
		async (kind) => {
			org.customDomain = null;
			bindDomain();
			op.kind = kind;
			mocks.beforeFinish.mockImplementation(() => {
				org.customDomain = host;
				org.metadata = { customDomainRevision: "attached" };
			});
			await expect(run()).rejects.toThrow("Organization domain changed");
			expect(org.customDomain).toBe(host);
			expect(mocks.check).not.toHaveBeenCalled();
			expect(mocks.remove).not.toHaveBeenCalled();
		},
	);
	it("completes an unchanged empty workspace without a provider call", async () => {
		org.customDomain = null;
		bindDomain();
		await run();
		expect(op.state).toBe("succeeded");
		expect(mocks.remove).not.toHaveBeenCalled();
		expect(mocks.check).not.toHaveBeenCalled();
	});
	it.each([null, { theme: "dark" }, { customDomainRevision: "one" }])(
		"ignores a replay after the first commit for %j",
		async (metadata) => {
			org.metadata = metadata;
			bindDomain();
			mocks.retry = true;
			mocks.afterCommit.mockImplementation(() => {
				org.metadata = { customDomainRevision: "later" };
				org.domainVerified = null;
			});
			await run();
			expect(org.domainVerified).toBeNull();
			expect(op.state).toBe("succeeded");
			expect(mocks.check).toHaveBeenCalledOnce();
		},
	);
	it("keeps a prior verification when the provider check fails", async () => {
		const date = new Date();
		org.domainVerified = date;
		mocks.check.mockResolvedValue({
			verified: false,
			error: "Provider unavailable",
		});
		await expect(run()).rejects.toThrow("Provider unavailable");
		expect(org.domainVerified).toBe(date);
	});
	it("rotates the marker when detaching a legacy host", async () => {
		op.kind = "remove_organization_domain";
		org.metadata = { theme: "dark" };
		await run();
		expect(org.customDomain).toBeNull();
		expect(org.metadata).toMatchObject({
			theme: "dark",
			customDomainRevision: expect.any(String),
		});
		expect(mocks.remove).toHaveBeenCalledOnce();
	});
	it("recovers a previously added host on a provider conflict without losing metadata", async () => {
		op.kind = "set_organization_domain";
		op.payload.domain = host;
		org.customDomain = null;
		bindDomain();
		org.metadata = { theme: "dark" };
		mocks.add.mockResolvedValue({
			error: { status: 409, message: "Already exists" },
		});
		mocks.lookup.mockResolvedValue({ name: host, verified: true });
		await run();
		expect(org.customDomain).toBe(host);
		expect(org.domainVerified).toBeInstanceOf(Date);
		expect(org.metadata).toMatchObject({
			theme: "dark",
			customDomainRevision: expect.any(String),
		});
	});
	it("does not treat a provider refusal as a previous add", async () => {
		op.kind = "set_organization_domain";
		op.payload.domain = host;
		org.customDomain = null;
		bindDomain();
		mocks.add.mockResolvedValue({ error: { status: 403, message: "Denied" } });
		mocks.lookup.mockResolvedValue({ name: host, verified: true });
		await expect(run()).rejects.toThrow("Denied");
		expect(mocks.lookup).not.toHaveBeenCalled();
		expect(org.customDomain).toBeNull();
	});
});

const operations = [
	"remove_organization_domain",
	"verify_organization_domain",
	"set_organization_domain",
] as const;
function assertNoProviderCalls() {
	expect(mocks.add).not.toHaveBeenCalled();
	expect(mocks.lookup).not.toHaveBeenCalled();
	expect(mocks.check).not.toHaveBeenCalled();
	expect(mocks.remove).not.toHaveBeenCalled();
}

describe.each(operations)("%s before the worker starts", (kind) => {
	beforeEach(() => {
		op.kind = kind;
		if (kind === "set_organization_domain")
			op.payload.domain = "proposed.example.test";
	});

	it.each([
		{ label: "A to B", initial: host, changes: ["two.example.test"] },
		{
			label: "A to B to A",
			initial: host,
			changes: ["two.example.test", host],
		},
		{ label: "empty to A to empty", initial: null, changes: [host, null] },
		{ label: "A removed", initial: host, changes: [null] },
		{ label: "first attachment", initial: null, changes: [host] },
	])(
		"refuses $label without contacting the provider",
		async ({ initial, changes }) => {
			org.customDomain = initial;
			org.metadata = { customDomainRevision: "queued" };
			bindDomain();
			for (const [index, next] of changes.entries()) {
				org.customDomain = next;
				org.metadata = { customDomainRevision: `changed-${index}` };
			}
			const original = structuredClone(org);
			await expect(run()).rejects.toThrow("Organization domain changed");
			expect(op.state).toBe("failed");
			expect(org).toEqual(original);
			assertNoProviderCalls();
			await run();
			expect(op.state).toBe("failed");
			assertNoProviderCalls();
		},
	);

	it.each([undefined, null, { host: null }, { revision: null }, {}])(
		"fails closed for an unbound or partial job %j",
		async (expected) => {
			org.customDomain = null;
			op.payload.expectedDomain = expected;
			await expect(run()).rejects.toThrow("Missing queued domain snapshot");
			expect(op.state).toBe("failed");
			assertNoProviderCalls();
		},
	);

	it("does not infer a target for old jobs from a non-empty workspace", async () => {
		op.payload.expectedDomain = undefined;
		await expect(run()).rejects.toThrow("Missing queued domain snapshot");
		assertNoProviderCalls();
		expect(org.customDomain).toBe(host);
	});

	it("executes an unchanged attachment once when the same job is delivered twice", async () => {
		org.metadata = { customDomainRevision: "v1", theme: "dark" };
		bindDomain();
		org.metadata = { customDomainRevision: "v1", theme: "light" };
		await run();
		await run();
		expect(op.state).toBe("succeeded");
		expect(mocks.check).toHaveBeenCalledTimes(
			kind === "remove_organization_domain" ? 0 : 1,
		);
		expect(mocks.remove).toHaveBeenCalledTimes(
			kind === "remove_organization_domain" ? 1 : 0,
		);
		expect(mocks.add).toHaveBeenCalledTimes(
			kind === "set_organization_domain" ? 1 : 0,
		);
		expect(org.metadata).toMatchObject({ theme: "light" });
	});
});
