import type { Organisation } from "@cap/web-domain";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { checkOrganizationDomain } from "@/actions/organization/check-domain";
import { removeOrganizationDomain } from "@/actions/organization/remove-domain";
import { updateDomain } from "@/actions/organization/update-domain";

type Row = {
	id: string;
	customDomain: string | null;
	domainVerified: Date | null;
	metadata?: unknown;
};
type Predicate = (row: Row) => boolean;

const mocks = vi.hoisted(() => ({
	rows: [] as Row[],
	user: vi.fn(),
	isPro: vi.fn(),
	authorize: vi.fn(),
	check: vi.fn(),
	add: vi.fn(),
	remove: vi.fn(),
	refresh: vi.fn(),
}));

vi.mock("@cap/database/auth/session", () => ({ getCurrentUser: mocks.user }));
vi.mock("@cap/utils", () => ({ userIsPro: mocks.isPro }));
vi.mock("@/actions/organization/authorization", () => ({
	requireOrganizationSettingsManager: mocks.authorize,
}));
vi.mock("@/actions/organization/domain-utils", () => ({
	checkDomainStatus: mocks.check,
	addDomain: mocks.add,
}));
vi.mock("next/cache", () => ({ revalidatePath: mocks.refresh }));
vi.mock("@cap/database/schema", () => ({
	organizations: { id: "id", customDomain: "customDomain" },
}));
vi.mock("drizzle-orm", () => ({
	eq: (column: keyof Row, value: unknown) => (row: Row) =>
		row[column] === value,
	isNull: (column: keyof Row) => (row: Row) => row[column] === null,
	and:
		(...conditions: Predicate[]) =>
		(row: Row) =>
			conditions.every((matches) => matches(row)),
}));
vi.mock("@cap/database", () => {
	const db = {
		select: () => ({
			from: () => ({
				where: (matches: Predicate) => {
					const rows = mocks.rows.filter(matches).map((row) => ({ ...row }));
					return Object.assign(Promise.resolve(rows), {
						limit: (count: number) =>
							Object.assign(Promise.resolve(rows.slice(0, count)), {
								for: () => Promise.resolve(rows.slice(0, count)),
							}),
					});
				},
			}),
		}),
		update: () => ({
			set: (changes: Partial<Row>) => ({
				where: async (matches: Predicate) => {
					const rows = mocks.rows.filter(matches);
					for (const row of rows) Object.assign(row, changes);
					return [{ affectedRows: rows.length }];
				},
			}),
		}),
	};
	return {
		db: () => ({
			...db,
			transaction: (run: (tx: typeof db) => Promise<unknown>) => run(db),
		}),
	};
});

const id = "workspace" as Organisation.OrganisationId;
const a = "a.example.test";
const b = "b.example.test";
const verifiedAt = new Date("2026-01-01T00:00:00Z");
const current: Row = { id, customDomain: a, domainVerified: null };
const stale = { stale: true };

function replace(host: string | null, verified: boolean) {
	current.customDomain = host;
	current.domainVerified = verified ? verifiedAt : null;
	return { ...current };
}

function defer<T>(operation: ReturnType<typeof vi.fn>) {
	const started = Promise.withResolvers<void>();
	const result = Promise.withResolvers<T>();
	operation.mockImplementationOnce(() => {
		started.resolve();
		return result.promise;
	});
	return { started: started.promise, resolve: result.resolve };
}

beforeEach(() => {
	vi.resetAllMocks();
	vi.stubGlobal("fetch", mocks.remove);
	mocks.user.mockResolvedValue({ id: "owner" });
	mocks.isPro.mockReturnValue(true);
	mocks.add.mockResolvedValue({});
	mocks.check.mockResolvedValue({ verified: true });
	mocks.remove.mockResolvedValue(new Response(null, { status: 204 }));
	delete current.metadata;
	replace(a, false);
	mocks.rows = [
		current,
		{ id: "other", customDomain: null, domainVerified: null },
	];
});

afterEach(() => {
	vi.unstubAllGlobals();
	expect(mocks.rows[1]).toEqual({
		id: "other",
		customDomain: null,
		domainVerified: null,
	});
});

describe("organization domain responses", () => {
	it.each([
		{ before: false, verified: true, next: b, nextVerified: false },
		{ before: true, verified: false, next: b, nextVerified: true },
		{ before: false, verified: true, next: null, nextVerified: false },
		{ before: true, verified: true, next: b, nextVerified: false },
		{ before: false, verified: false, next: null, nextVerified: false },
	])(
		"discards A's $verified check after switching from $before to $next",
		async ({ before, verified, next, nextVerified }) => {
			replace(a, before);
			const provider = defer<{ verified: boolean }>(mocks.check);
			const check = checkOrganizationDomain(id, a);
			await provider.started;
			const replacement = replace(next, nextVerified);
			provider.resolve({ verified });
			const result = await check;
			expect(current).toEqual(replacement);
			expect(result).toEqual(stale);
		},
	);

	it.each([b, null])(
		"discards verification during setup if A becomes %s",
		async (next) => {
			replace(null, false);
			const provider = defer<{ verified: boolean }>(mocks.check);
			const update = updateDomain("  A.EXAMPLE.TEST ", id);
			await provider.started;
			expect(current.customDomain).toBe(a);
			const replacement = replace(next, false);
			provider.resolve({ verified: true });
			const result = await update;
			expect(current).toEqual(replacement);
			expect(result).toEqual(stale);
		},
	);

	it("keeps B when an earlier provider add finishes", async () => {
		replace(null, false);
		const provider = defer<object>(mocks.add);
		const update = updateDomain(a, id);
		await provider.started;
		const replacement = replace(b, true);
		provider.resolve({});
		const result = await update;
		expect(current).toEqual(replacement);
		expect(result).toEqual(stale);
		expect(mocks.check).not.toHaveBeenCalled();
	});

	it("keeps B when the provider finishes removing A", async () => {
		const provider = defer<Response>(mocks.remove);
		const removal = removeOrganizationDomain(id, a);
		await provider.started;
		const replacement = replace(b, true);
		provider.resolve(new Response(null, { status: 204 }));
		const result = await removal;
		expect(current).toEqual(replacement);
		expect(result).toEqual(stale);
		expect(mocks.remove.mock.calls[0]?.[0]).toContain(`/domains/${a}?`);
	});

	it("rejects a stale confirmation before contacting the provider", async () => {
		const replacement = replace(b, true);
		expect(await removeOrganizationDomain(id, a)).toEqual(stale);
		expect(await checkOrganizationDomain(id, a)).toEqual(stale);
		expect(await updateDomain(a, id)).toEqual(stale);
		expect(current).toEqual(replacement);
		expect(mocks.remove).not.toHaveBeenCalled();
		expect(mocks.check).not.toHaveBeenCalled();
		expect(mocks.add).not.toHaveBeenCalled();
	});

	it.each([false, true])(
		"handles a delayed $0 result for unchanged A",
		async (verified) => {
			replace(a, !verified);
			const provider = defer<{ verified: boolean }>(mocks.check);
			const check = checkOrganizationDomain(id, a);
			await provider.started;
			provider.resolve({ verified });
			expect(await check).toEqual({ verified });
			expect(current.domainVerified).toEqual(
				verified ? expect.any(Date) : null,
			);
			expect(mocks.authorize).toHaveBeenCalledWith("owner", id);
		},
	);

	it("retains the existing verification date for a confirmed host", async () => {
		replace(a, true);
		expect(await checkOrganizationDomain(id, a)).toEqual({ verified: true });
		expect(current.domainVerified).toBe(verifiedAt);
	});

	it("attaches and verifies the normalized host", async () => {
		replace(null, false);
		expect(await updateDomain("  A.EXAMPLE.TEST ", id)).toEqual({
			verified: true,
		});
		expect(mocks.add).toHaveBeenCalledWith(a);
		expect(mocks.check.mock.calls[0]?.[0]).toBe(a);
		expect(current).toMatchObject({
			id,
			customDomain: a,
			domainVerified: expect.any(Date),
		});
	});

	it("rechecks an already attached host without registering it again", async () => {
		replace(a, true);
		expect(await updateDomain(" A.EXAMPLE.TEST ", id)).toEqual({
			verified: true,
		});
		expect(mocks.add).not.toHaveBeenCalled();
		expect(mocks.check.mock.calls[0]?.[0]).toBe(a);
		expect(current.domainVerified).toBe(verifiedAt);
	});

	it("allows a confirmed removal followed by attaching a new host", async () => {
		const removed = await removeOrganizationDomain(id, a);
		expect(removed).toMatchObject({ success: true });
		if ("stale" in removed) throw new Error("Unexpected stale removal");
		expect(current.customDomain).toBeNull();
		expect(await updateDomain(b, id, removed.revision)).toEqual({
			verified: true,
		});
		expect(current).toMatchObject({
			id,
			customDomain: b,
			domainVerified: expect.any(Date),
		});
	});

	it("does not use another host's provider result", async () => {
		mocks.check.mockResolvedValue({ verified: true, status: { name: b } });
		expect(await checkOrganizationDomain(id, a)).toEqual(stale);
		expect(current.domainVerified).toBeNull();
	});

	it("preserves verification on a provider lookup error", async () => {
		const original = replace(a, true);
		const error = { verified: false, error: "Failed to check domain status" };
		mocks.check.mockResolvedValue(error);
		expect(await checkOrganizationDomain(id, a)).toEqual(error);
		expect(current).toEqual(original);
	});

	it("keeps an empty slot empty when the provider rejects an add", async () => {
		const original = replace(null, false);
		mocks.add.mockResolvedValue({
			error: { message: "Provider rejected the domain" },
		});
		await expect(updateDomain(a, id)).rejects.toThrow(
			"Provider rejected the domain",
		);
		expect(current).toEqual(original);
		expect(mocks.check).not.toHaveBeenCalled();
	});

	it.each(["signed out", "not a manager"])(
		"refuses all actions when %s",
		async (reason) => {
			const original = replace(a, true);
			if (reason === "signed out") mocks.user.mockResolvedValue(null);
			else mocks.authorize.mockRejectedValue(new Error("Forbidden"));
			const message = reason === "signed out" ? "Unauthorized" : "Forbidden";
			await expect(checkOrganizationDomain(id, a)).rejects.toThrow(message);
			await expect(removeOrganizationDomain(id, a)).rejects.toThrow(message);
			await expect(updateDomain(b, id)).rejects.toThrow(message);
			expect(current).toEqual(original);
			expect(mocks.check).not.toHaveBeenCalled();
			expect(mocks.remove).not.toHaveBeenCalled();
			expect(mocks.add).not.toHaveBeenCalled();
		},
	);

	it("requires Pro before adding a domain", async () => {
		replace(null, false);
		mocks.isPro.mockReturnValue(false);
		await expect(updateDomain(a, id)).rejects.toThrow("User is not subscribed");
		expect(mocks.add).not.toHaveBeenCalled();
	});
});

type ProviderCall =
	| "lookup"
	| "config"
	| "verify"
	| "create"
	| "delete"
	| "records";
function providerFixture() {
	const domains = new Set([a]);
	const calls: ProviderCall[] = [];
	const replies = new Map<ProviderCall, () => Response | Promise<Response>>();
	const fetch = vi.fn(async (url: string, options: RequestInit) => {
		const path = new URL(url).pathname;
		const call =
			options.method === "DELETE"
				? "delete"
				: path.endsWith("/verify")
					? "verify"
					: path.endsWith("/config")
						? "config"
						: path.endsWith("/records")
							? "records"
							: options.method === "POST"
								? "create"
								: "lookup";
		calls.push(call);
		const response = replies.get(call);
		if (response) {
			replies.delete(call);
			return response();
		}
		const name = path.split("/").at(call === "verify" ? -2 : -1) ?? "";
		switch (call) {
			case "config":
				return Response.json({ misconfigured: false });
			case "records":
				return Response.json({
					records: [{ type: "A", name: "", value: "192.0.2.1" }],
				});
			case "create": {
				const { name } = JSON.parse(String(options.body));
				domains.add(name);
				return Response.json({ name, verified: false });
			}
			case "delete":
				domains.delete(name);
				return new Response(null, { status: 204 });
			default:
				return domains.has(name)
					? Response.json({ name, verified: call === "verify" })
					: Response.json({ error: { code: "not_found" } }, { status: 404 });
		}
	});
	vi.stubGlobal("fetch", fetch);
	function pause(call: ProviderCall) {
		const started = Promise.withResolvers<void>();
		const reply = Promise.withResolvers<Response>();
		replies.set(call, () => {
			started.resolve();
			return reply.promise;
		});
		return { started: started.promise, resolve: reply.resolve };
	}
	return { domains, calls, replies, pause };
}

describe("provider and attachment lifetime", () => {
	let provider: ReturnType<typeof providerFixture>;
	beforeEach(async () => {
		const real = await vi.importActual<
			typeof import("@/actions/organization/domain-utils")
		>("@/actions/organization/domain-utils");
		mocks.check.mockImplementation(real.checkDomainStatus);
		mocks.add.mockImplementation(real.addDomain);
		provider = providerFixture();
		vi.spyOn(console, "error").mockImplementation(() => {});
	});

	it.each([
		["lookup", 503, { verified: false }],
		["config", 429, { misconfigured: true }],
		["verify", 403, { error: { message: "denied" } }],
		["verify", 200, {}],
		["verify", 200, { verified: "false" }],
		["verify", 200, { verified: false, name: b }],
		["lookup", 200, { error: { code: "not_found" } }],
		["config", 200, {}],
		["lookup", 404, { error: { code: "not_found" } }],
	] as const)(
		"keeps verification on %s HTTP %i with %j",
		async (call, code, body) => {
			const saved = replace(a, true);
			provider.replies.set(call, () => Response.json(body, { status: code }));
			expect(await checkOrganizationDomain(id, a)).toMatchObject({
				error: "Failed to check domain status",
			});
			expect(current).toEqual(saved);
			if (call !== "verify") expect(provider.calls).not.toContain("verify");
		},
	);

	it("accepts an explicit negative verification", async () => {
		replace(a, true);
		provider.replies.set("verify", () =>
			Response.json({ name: a, verified: false }),
		);
		expect(await checkOrganizationDomain(id, a)).toMatchObject({
			verified: false,
		});
		expect(current.domainVerified).toBeNull();
	});

	it("does not attach after a failed provider add with an apparent success body", async () => {
		replace(null, false);
		provider.replies.set("create", () =>
			Response.json({ name: b }, { status: 503 }),
		);
		await expect(updateDomain(b, id)).rejects.toThrow();
		expect(current.customDomain).toBeNull();
		expect(provider.calls).toEqual(["create"]);
	});

	it("cannot stamp a new A with an earlier A's verification", async () => {
		current.metadata = { branding: { playerColor: "#ABCDEF" } };
		const held = provider.pause("verify");
		const old = checkOrganizationDomain(id, a);
		await held.started;
		const removed = await removeOrganizationDomain(id, a);
		if ("stale" in removed) throw new Error("Removal lost its host");
		provider.replies.set("verify", () =>
			Response.json({ name: a, verified: false }),
		);
		await updateDomain(a, id, removed.revision);
		expect(current.customDomain).toBe(a);
		expect(current.domainVerified).toBeNull();
		held.resolve(Response.json({ name: a, verified: true }));
		const result = await old;
		expect(current.domainVerified).toBeNull();
		expect(result).toEqual(stale);
		expect(current.metadata).toMatchObject({
			branding: { playerColor: "#ABCDEF" },
			customDomainRevision: expect.any(String),
		});
	});

	it("skips provider verification after ownership changed during lookup", async () => {
		const lookup = provider.pause("lookup");
		const pending = checkOrganizationDomain(id, a);
		await lookup.started;
		replace(b, true);
		lookup.resolve(Response.json({ name: a, verified: false }));
		expect(await pending).toEqual(stale);
		expect(provider.calls).not.toContain("verify");
	});

	it("rejects a late delete receipt after the same name was reattached", async () => {
		const held = provider.pause("delete");
		const old = removeOrganizationDomain(id, a);
		await held.started;
		const removed = await removeOrganizationDomain(id, a);
		if ("stale" in removed) throw new Error("Unexpected stale removal");
		await updateDomain(a, id, removed.revision);
		const reattached = { ...current };
		expect(reattached.customDomain).toBe(a);
		held.resolve(new Response(null, { status: 204 }));
		const result = await old;
		expect(current).toEqual(reattached);
		expect(result).toEqual(stale);
		expect(provider.calls.filter((call) => call === "delete")).toHaveLength(2);
	});

	it("leaves an empty slot alone after an intervening attach and detach", async () => {
		replace(null, false);
		provider.domains.clear();
		const held = provider.pause("create");
		const old = updateDomain(a, id);
		await held.started;
		await updateDomain(b, id);
		const { domainRevision } = await import("@/lib/domain-revision");
		await removeOrganizationDomain(id, b, domainRevision(current.metadata));
		expect(current.customDomain).toBeNull();
		provider.domains.add(a);
		held.resolve(Response.json({ name: a }));
		const result = await old;
		expect(current.customDomain).toBeNull();
		expect(result).toEqual(stale);
		expect(provider.domains.has(a)).toBe(true);
		expect(provider.calls.filter((call) => call === "delete")).toHaveLength(1);
	});

	it("refuses to delete a name now held by another workspace", async () => {
		const guard = defer<void>(mocks.authorize);
		const pending = removeOrganizationDomain(id, a);
		await guard.started;
		replace(null, false);
		mocks.rows.push({
			id: "claimant",
			customDomain: a,
			domainVerified: verifiedAt,
		});
		guard.resolve();
		const result = await pending;
		expect(provider.calls).not.toContain("delete");
		expect(result).toEqual(stale);
		expect(provider.domains.has(a)).toBe(true);
	});

	it("does not roll back a provider name claimed during an in-flight add", async () => {
		replace(null, false);
		const held = provider.pause("create");
		const pending = updateDomain(a, id);
		await held.started;
		mocks.rows.push({
			id: "claimant",
			customDomain: a,
			domainVerified: verifiedAt,
		});
		held.resolve(Response.json({ name: a }));
		expect(await pending).toEqual(stale);
		expect(current.customDomain).toBeNull();
		expect(provider.domains.has(a)).toBe(true);
		expect(provider.calls).not.toContain("delete");
	});

	it("does not issue a second provider write if a dispatched delete crosses a transfer", async () => {
		const held = provider.pause("delete");
		const removal = removeOrganizationDomain(id, a);
		await held.started;
		replace(null, false);
		const claimant = {
			id: "claimant",
			customDomain: a,
			domainVerified: verifiedAt,
		};
		mocks.rows.push(claimant);
		provider.domains.delete(a);
		held.resolve(new Response(null, { status: 204 }));
		const result = await removal;
		expect(claimant.customDomain).toBe(a);
		expect(claimant.domainVerified).toBe(verifiedAt);
		expect(provider.calls).toEqual(["delete"]);
		expect(result).toEqual(stale);
	});

	it("accepts a confirmed misconfiguration without a verification POST", async () => {
		replace(a, true);
		provider.replies.set("config", () =>
			Response.json({ misconfigured: true }),
		);
		expect(await checkOrganizationDomain(id, a)).toMatchObject({
			verified: false,
		});
		expect(current.domainVerified).toBeNull();
		expect(provider.calls).not.toContain("verify");
	});

	it.each([
		{ value: [] },
		{ value: "legacy" },
		{ value: 42 },
		{ value: { customDomainRevision: 0 } },
	])("preserves invalid metadata $value", async ({ value }) => {
		current.metadata = value;
		await expect(removeOrganizationDomain(id, a)).rejects.toThrow();
		expect(provider.calls).toHaveLength(0);
		expect(current.metadata).toBe(value);
	});

	it("rejects an old confirmation for a different attachment of A", async () => {
		current.metadata = { customDomainRevision: "new-attachment" };
		expect(await removeOrganizationDomain(id, a, "old-attachment")).toEqual(
			stale,
		);
		expect(provider.calls).toHaveLength(0);
	});
});
