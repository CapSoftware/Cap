import type { SQL } from "drizzle-orm";
import { MySqlDialect } from "drizzle-orm/mysql-core";
import { Hono } from "hono";
import { beforeEach, describe, expect, it, vi } from "vitest";

type KeyRow = {
	id: string;
	userId: string;
	source: string;
	createdAt: Date;
};

const state = vi.hoisted(() => ({
	rows: [] as KeyRow[],
	clock: 0,
	base: 0,
	userId: "user-1",
	browserVersion: 2,
	databaseVersion: 2,
	signedIn: true,
	events: [] as string[],
	mints: new Map<string, number>(),
	limiterCalls: [] as [string, string | undefined][],
}));

const dialect = new MySqlDialect();
const params = (condition: SQL) => dialect.sqlToQuery(condition).params;
const sortsNewestFirst = (ordering: SQL) =>
	/`createdAt` desc$/.test(dialect.sqlToQuery(ordering).sql);

function countRecent(condition: SQL) {
	const [userId, source, sinceParam] = params(condition);
	if (typeof sinceParam !== "string" || !/^\d{4}-\d{2}-\d{2} /.test(sinceParam))
		return [];
	const since = new Date(`${sinceParam.replace(" ", "T")}Z`);
	state.events.push("count");
	return [
		{
			total: state.rows.filter(
				(row) =>
					row.userId === userId &&
					row.source === source &&
					row.createdAt > since,
			).length,
		},
	];
}

function keysTable() {
	const insert = () => ({
		values: async (value: Omit<KeyRow, "createdAt">) => {
			state.events.push("insert");
			state.clock += 1;
			state.rows.push({
				...value,
				createdAt: new Date(state.base + state.clock),
			});
		},
	});
	const select = () => ({
		from: () => ({
			where: (condition: SQL) =>
				Object.assign(
					Promise.resolve().then(() => countRecent(condition)),
					{
						for: async (strength: string) => {
							state.events.push(
								`lock:${strength}:${params(condition).join(",")}`,
							);
							return [{ authSessionVersion: state.databaseVersion }];
						},
						orderBy: (ordering: SQL) => ({
							limit: (limit: number) => ({
								offset: async (offset: number) => {
									const [userId, source, excludedId] = params(condition);
									const direction = sortsNewestFirst(ordering) ? -1 : 1;
									return state.rows
										.filter(
											(row) =>
												row.userId === userId &&
												row.source === source &&
												row.id !== excludedId,
										)
										.sort(
											(a, b) =>
												direction *
												(a.createdAt.getTime() - b.createdAt.getTime()),
										)
										.slice(offset, offset + limit)
										.map((row) => ({ id: row.id }));
								},
							}),
						}),
					},
				),
		}),
	});
	const remove = () => ({
		where: async (condition: SQL) => {
			const ids = new Set(params(condition));
			state.rows = state.rows.filter((row) => !ids.has(row.id));
		},
	});
	return { insert, select, delete: remove };
}

vi.mock("@cap/database", () => ({
	db: () => {
		const table = keysTable();
		return {
			...table,
			transaction: async (callback: (tx: typeof table) => Promise<unknown>) =>
				callback(table),
		};
	},
}));
vi.mock("@cap/database/auth/session", () => ({
	getBrowserCredentialSession: async () =>
		state.signedIn
			? { id: state.userId, authSessionVersion: state.browserVersion }
			: null,
	getCurrentUser: async () =>
		state.signedIn ? { id: state.userId, email: "account@example.test" } : null,
}));
vi.mock("@cap/database/auth/auth-options", () => ({
	decodeSessionToken: async () => ({ id: state.userId, exp: 1234 }),
}));
vi.mock("@/lib/rate-limit", async (importOriginal) => ({
	...(await importOriginal<typeof import("@/lib/rate-limit")>()),
	isRateLimited: async (ruleId: string, opts?: { key?: string }) => {
		state.limiterCalls.push([ruleId, opts?.key]);
		const key = opts?.key ?? "";
		const seen = (state.mints.get(key) ?? 0) + 1;
		state.mints.set(key, seen);
		return seen > 20;
	},
}));
vi.mock("@cap/env", () => ({
	serverEnv: () => ({
		NEXTAUTH_SECRET: "secret",
		WEB_URL: "https://cap.example",
	}),
}));

const browserState = "S0fJzqKxpsugWDC3ExLQ1Q";
const desktopSessionUrl = "https://cap.example/api/desktop/session";
const { app: sessionApp } = await import(
	"@/app/api/desktop/[...route]/session"
);
const app = new Hono().basePath("/api/desktop").route("/session", sessionApp);

const requestApproval = async (
	body = new URLSearchParams({
		type: "api_key",
		platform: "web",
		port: "49152",
		state: browserState,
		accountId: "user-1",
	}),
	headers: HeadersInit = { "Sec-Fetch-Site": "same-origin" },
) => {
	return app.request(`${desktopSessionUrl}/approve`, {
		method: "POST",
		headers,
		body,
	});
};

const requestApiKey = async () => {
	const response = await requestApproval();
	const location = response.headers.get("location");
	if (!location) throw new Error("expected a loopback redirect");
	return new URL(location).searchParams.get("api_key");
};

const desktopKeys = (userId: string) =>
	state.rows.filter((row) => row.userId === userId && row.source === "desktop");

describe("desktop api key sign-in", () => {
	beforeEach(() => {
		state.rows = [];
		state.clock = 0;
		state.base = Date.now();
		state.userId = "user-1";
		state.browserVersion = 2;
		state.databaseVersion = 2;
		state.signedIn = true;
		state.events = [];
		state.mints.clear();
		state.limiterCalls = [];
	});

	it("renders a private consent page before creating a credential", async () => {
		const response = await app.request(
			`${desktopSessionUrl}/request?type=api_key&platform=web&port=49152&state=${browserState}`,
		);
		const page = await response.text();

		expect(response.status).toBe(200);
		expect(response.headers.get("cache-control")).toBe("private, no-store");
		expect(response.headers.get("x-frame-options")).toBe("DENY");
		expect(page).toContain('method="post" action="approve"');
		expect(page).toContain(`name="state" value="${browserState}"`);
		expect(page).toContain('name="accountId" value="user-1"');
		expect(page).toContain("account@example.test");
		expect(response.headers.get("location")).toBeNull();
		expect(state.events).toEqual([]);
		expect(state.limiterCalls).toEqual([]);
	});

	it("accepts a same-origin native handoff in browsers without fetch metadata", async () => {
		const response = await requestApproval(undefined, {
			Origin: "https://cap.example",
		});
		const location = response.headers.get("location") ?? "";
		const callback = new URL(location);

		expect(response.status).toBe(303);
		expect(response.headers.get("cache-control")).toBe("private, no-store");
		expect(callback.origin).toBe("http://127.0.0.1:49152");
		expect(callback.searchParams.get("state")).toBe(browserState);
		expect(callback.searchParams.get("user_id")).toBe("user-1");
		expect(desktopKeys("user-1")).toHaveLength(1);
	});

	it.each<HeadersInit>([{}, { "Sec-Fetch-Site": "same-site" }])(
		"requires a same-origin signal before processing approval (%j)",
		async (headers) => {
			const response = await requestApproval(undefined, headers);

			expect(response.status).toBe(403);
			expect(state.events).toEqual([]);
			expect(state.limiterCalls).toEqual([]);
		},
	);

	it("asks for consent again if the signed-in browser account has changed", async () => {
		state.userId = "user-2";
		const response = await requestApproval();
		const continuation = new URL(response.headers.get("location") ?? "");

		expect(response.status).toBe(303);
		expect(continuation.pathname).toBe("/api/desktop/session/request");
		expect(continuation.searchParams.get("state")).toBe(browserState);
		expect(state.events).toEqual([]);
		expect(state.limiterCalls).toEqual([]);
	});

	it("returns an expired credential session to login without minting", async () => {
		state.databaseVersion = 3;
		const response = await requestApproval();
		const location = new URL(response.headers.get("location") ?? "");

		expect(response.status).toBe(303);
		expect(location.pathname).toBe("/login");
		const continuation = new URL(location.searchParams.get("next") ?? "");
		expect(continuation.pathname).toBe("/api/desktop/session/request");
		expect(continuation.searchParams.get("state")).toBe(browserState);
		expect(state.events).toEqual(["lock:update:user-1"]);
		expect(desktopKeys("user-1")).toEqual([]);
	});

	it("preserves an approved legacy token callback", async () => {
		const response = await requestApproval(
			new URLSearchParams({
				type: "session",
				platform: "web",
				port: "49152",
				accountId: "user-1",
			}),
			{
				"Sec-Fetch-Site": "same-origin",
				Cookie: "next-auth.session-token=test-session",
			},
		);
		const callback = new URL(response.headers.get("location") ?? "");

		expect(response.status).toBe(303);
		expect(callback.origin).toBe("http://127.0.0.1:49152");
		expect(callback.searchParams.get("token")).toBe("test-session");
		expect(callback.searchParams.get("expires")).toBe("1234");
		expect(state.events).toEqual([]);
	});

	it("continues through the native app when no loopback listener is available", async () => {
		const response = await requestApproval(
			new URLSearchParams({
				type: "api_key",
				platform: "web",
				state: browserState,
				accountId: "user-1",
			}),
		);
		const callback = new URL(response.headers.get("location") ?? "");

		expect(response.status).toBe(303);
		expect(callback.protocol).toBe("cap-desktop:");
		expect(callback.hostname).toBe("signin");
		expect(callback.searchParams.get("state")).toBe(browserState);
		expect(desktopKeys("user-1").map((row) => row.id)).toEqual([
			callback.searchParams.get("api_key"),
		]);
	});

	it("preserves the browser fallback on an approved desktop handoff", async () => {
		const response = await requestApproval(
			new URLSearchParams({
				type: "api_key",
				platform: "desktop",
				port: "49152",
				state: browserState,
				accountId: "user-1",
			}),
		);
		const page = await response.text();

		expect(response.status).toBe(200);
		expect(response.headers.get("cache-control")).toBe("private, no-store");
		expect(page).toContain("cap-desktop://signin?");
		expect(page).toContain('href="http://127.0.0.1:49152/?');
		expect(page).toContain(`state=${browserState}`);
		expect(desktopKeys("user-1")).toHaveLength(1);
	});

	it("returns a new key that stays stored for the signed-in user", async () => {
		const apiKey = await requestApiKey();

		expect(apiKey).toMatch(/^[0-9a-f-]{36}$/);
		expect(desktopKeys("user-1").map((row) => row.id)).toEqual([apiKey]);
	});

	it("keeps existing desktop keys when a user signs in on another device", async () => {
		const first = await requestApiKey();
		const second = await requestApiKey();

		expect(desktopKeys("user-1").map((row) => row.id)).toEqual([first, second]);
	});

	it("keeps only the 20 newest desktop keys per user", async () => {
		const twoHoursAgo = state.base - 2 * 60 * 60 * 1000;
		state.rows.push(
			...Array.from({ length: 20 }, (_, index) => ({
				id: `old-${index}`,
				userId: "user-1",
				source: "desktop",
				createdAt: new Date(twoHoursAgo + index),
			})),
			{
				id: "mobile-key",
				userId: "user-1",
				source: "mobile",
				createdAt: new Date(0),
			},
			{
				id: "other-user-key",
				userId: "user-2",
				source: "desktop",
				createdAt: new Date(0),
			},
		);

		const issued: (string | null)[] = [];
		for (let index = 0; index < 5; index++) issued.push(await requestApiKey());

		expect(desktopKeys("user-1").map((row) => row.id)).toEqual([
			...Array.from({ length: 15 }, (_, index) => `old-${5 + index}`),
			...issued,
		]);
		expect(state.rows.map((row) => row.id)).toEqual(
			expect.arrayContaining(["mobile-key", "other-user-key"]),
		);
	});

	it("trims a long key history down to the 20 newest", async () => {
		for (let index = 0; index < 1030; index++) {
			state.rows.push({
				id: `old-${index}`,
				userId: "user-1",
				source: "desktop",
				createdAt: new Date(-1_000_000 + index),
			});
		}

		const apiKey = await requestApiKey();

		expect(desktopKeys("user-1").map((row) => row.id)).toEqual([
			...Array.from({ length: 19 }, (_, index) => `old-${1011 + index}`),
			apiKey,
		]);
	});

	it("locks the user's row before counting and adding a key", async () => {
		await requestApiKey();

		expect(state.events).toEqual(["lock:update:user-1", "count", "insert"]);
	});

	it("issues no key once 20 desktop keys were made in the last hour", async () => {
		state.rows.push({
			id: "hour-old",
			userId: "user-1",
			source: "desktop",
			createdAt: new Date(state.base - 61 * 60 * 1000),
		});
		for (let index = 0; index < 20; index++) {
			expect(await requestApiKey()).toMatch(/^[0-9a-f-]{36}$/);
		}
		state.mints.clear();
		state.events = [];

		const refused = await requestApproval();

		expect(refused.status).toBe(429);
		expect(refused.headers.get("location")).toBeNull();
		expect(state.events).toEqual(["lock:update:user-1", "count"]);
		expect(desktopKeys("user-1")).toHaveLength(20);
	});

	it("keeps counting keys issued before a sign-out that deleted them", async () => {
		for (let index = 0; index < 20; index++) await requestApiKey();
		state.rows = [];
		state.events = [];

		const refused = await requestApproval();

		expect(refused.status).toBe(429);
		expect(state.events).toEqual([]);
		expect(state.rows).toHaveLength(0);
		expect(state.limiterCalls).toHaveLength(21);
		for (const call of state.limiterCalls) {
			expect(call).toEqual(["rl_desktop_key_mint", "desktop-key-mint:user-1"]);
		}
	});
});
