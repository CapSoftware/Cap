import type { Context, Next } from "hono";
import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	logo: vi.fn(),
	metadata: null as unknown,
	locked: false,
	writes: [] as unknown[],
	role: "admin" as "admin" | "member",
}));

vi.mock("server-only", () => ({}));
vi.mock("@cap/database", () => {
	const db = {
		select: () => {
			const rows = [
				{
					id: "workspace",
					role: mocks.role,
					ownerId: "owner",
					name: "Example",
					iconUrl: null,
					tombstoneAt: null,
					metadata: mocks.metadata,
				},
			];
			const select = Object.assign(Promise.resolve(rows), {
				from: () => select,
				leftJoin: () => select,
				where: () => select,
				limit: () => select,
				for: (lock: string) => {
					mocks.locked = lock === "update";
					return Promise.resolve(rows);
				},
			});
			return select;
		},
		update: () => ({
			set: ({ metadata }: { metadata: unknown }) => ({
				where: async () => {
					mocks.writes.push(metadata);
					mocks.metadata = metadata;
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
vi.mock("@cap/database/auth/session", () => ({ getCurrentUser: vi.fn() }));
vi.mock("@cap/database/auth/domain-utils", () => ({
	isBlockedAccountEmail: () => false,
}));
vi.mock("@cap/database/emails/config", () => ({ sendEmail: vi.fn() }));
vi.mock("@cap/database/emails/feedback", () => ({ Feedback: vi.fn() }));
vi.mock("@cap/env", () => ({
	serverEnv: () => ({ WEB_URL: "https://example.test" }),
	buildEnv: { NEXT_PUBLIC_WEB_URL: "https://example.test" },
}));
vi.mock("@cap/utils", () => ({
	userIsPro: vi.fn(),
	stripe: vi.fn(),
	STRIPE_AVAILABLE: () => false,
	isProSubscription: vi.fn(),
	isValidStripePlanPriceId: vi.fn(),
}));
vi.mock("@cap/web-backend", () => ({ ImageUploads: {} }));
vi.mock("@/lib/server", () => ({ runPromise: mocks.logo }));
vi.mock("@/lib/server-analytics", () => ({ trackServerEvent: vi.fn() }));
vi.mock("@/lib/checkout/referral", () => ({}));
vi.mock("@/lib/checkout/live-subscription", () => ({}));
vi.mock("@/lib/checkout/plans", () => ({}));
vi.mock("@/lib/rate-limit", () => ({
	RATE_LIMIT_IDS: {},
	isRateLimited: vi.fn(),
}));
vi.mock("@/app/api/utils", () => ({
	withAuth: async (c: Context, next: Next) => {
		c.set("user", { id: "admin" });
		await next();
	},
	withOptionalAuth: vi.fn(),
}));

const { app } = await import("@/app/api/desktop/[...route]/root");
const colors = {
	primary: "#ABCDEF",
	secondary: null,
	accent: null,
	background: "#FFFFFF",
};
const save = () =>
	app.request("/organizations/workspace/branding", {
		method: "PATCH",
		headers: { "content-type": "application/json" },
		body: JSON.stringify({
			brandColors: { ...colors, primary: "#abcdef" },
			logo: { action: "remove" },
		}),
	});

beforeEach(() => {
	mocks.writes = [];
	mocks.role = "admin";
	mocks.locked = false;
	mocks.metadata = null;
	mocks.logo.mockResolvedValue(undefined);
});

describe("desktop branding after a pending logo operation", () => {
	it("changes only the four colors on the latest attachment", async () => {
		mocks.metadata = {
			customDomainRevision: "older",
			branding: { playerColor: "#000000" },
		};
		const started = Promise.withResolvers<void>();
		const pending = Promise.withResolvers<void>();
		mocks.logo.mockImplementationOnce(() => {
			started.resolve();
			return pending.promise;
		});
		const request = save();
		await started.promise;
		expect(mocks.locked).toBe(false);
		mocks.metadata = {
			customDomainRevision: "reattached",
			unknown: { preserve: true },
			branding: {
				playerColor: "#123456",
				shape: "square",
				colors: { obsolete: true, secondary: "#000000" },
			},
		};
		pending.resolve();
		expect((await request).status).toBe(200);
		expect(mocks.metadata).toEqual({
			customDomainRevision: "reattached",
			unknown: { preserve: true },
			branding: { playerColor: "#123456", shape: "square", colors },
		});
		expect(mocks.locked).toBe(true);
	});
	it.each([
		{ name: "SQL NULL", value: null },
		{ name: "JSON null", value: JSON.parse("null") as unknown },
		{ name: "missing branding", value: {} },
	])("initializes $name", async ({ value }) => {
		mocks.metadata = value;
		expect((await save()).status).toBe(200);
		expect(mocks.metadata).toEqual({ branding: { colors } });
	});
	it.each([
		{ value: [] },
		{ value: "legacy" },
		{ value: 42 },
		{ value: { branding: "invalid" } },
	])("keeps malformed metadata unchanged for $value", async ({ value }) => {
		mocks.metadata = value;
		expect((await save()).status).toBe(409);
		expect(mocks.logo).not.toHaveBeenCalled();
		expect(mocks.writes).toEqual([]);
		expect(mocks.metadata).toBe(value);
	});
	it("does not overwrite a new non-object value after the logo completes", async () => {
		mocks.logo.mockImplementationOnce(async () => {
			mocks.metadata = ["preserve"];
		});
		expect((await save()).status).toBe(409);
		expect(mocks.writes).toEqual([]);
		expect(mocks.metadata).toEqual(["preserve"]);
	});
	it("retains the existing permission check", async () => {
		mocks.role = "member";
		expect((await save()).status).toBe(403);
		expect(mocks.logo).not.toHaveBeenCalled();
		expect(mocks.writes).toEqual([]);
	});
});
