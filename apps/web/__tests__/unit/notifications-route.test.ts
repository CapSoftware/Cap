import { Context, Effect } from "effect";
import type { NextRequest } from "next/server";
import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	query: vi.fn(),
	avatarCalls: [] as string[],
}));

vi.mock("server-only", () => ({}));
vi.mock("@cap/database", async () => {
	const { drizzle } = await import("drizzle-orm/mysql-proxy");
	const client = drizzle(mocks.query);
	return { db: () => client };
});
vi.mock("@cap/database/auth/session", () => ({
	getCurrentUser: async () => ({ id: "viewer", activeOrganizationId: "org-1" }),
}));
vi.mock("@cap/web-backend", async () => {
	const { Context } = await import("effect");
	return { ImageUploads: Context.GenericTag("NotificationsImages") };
});
vi.mock("@/lib/server", () => ({
	runPromise: <A, E>(effect: Effect.Effect<A, E, unknown>) =>
		effect.pipe(
			Effect.provideService(Context.GenericTag("NotificationsImages"), {
				resolveImageUrl: (url: string) => {
					mocks.avatarCalls.push(url);
					return Effect.succeed(`signed:${url}`);
				},
			}),
			Effect.runPromise,
		),
}));

import { GET } from "@/app/api/notifications/route";

const createdAt = "2026-11-01 10:00:00";

const defaultNotificationRows: unknown[][] = [
	[
		"notification-1",
		"comment",
		{
			videoId: "video-1",
			authorId: "author-1",
			comment: { id: "comment-1", content: "Nice" },
		},
		null,
		createdAt,
	],
	[
		"notification-3",
		"comment",
		{
			videoId: "video-1",
			authorId: "author-1",
			comment: { id: "comment-3", content: "Again" },
		},
		null,
		createdAt,
	],
	[
		"notification-2",
		"anon_view",
		{ videoId: "video-1", anonName: "Fox", location: null },
		null,
		createdAt,
	],
];

const defaultUserRows: unknown[][] = [
	["author-1", "Author", "avatar.png"],
	["author-2", "Second Author", "avatar2.png"],
];

function rowsFor(
	query: string,
	notificationRows: unknown[][] = defaultNotificationRows,
	userRows: unknown[][] = defaultUserRows,
) {
	const lowered = query.toLowerCase();
	if (lowered.includes("count(*)"))
		return [
			["comment", 2],
			["view", 1],
			["anon_view", 3],
		];
	if (lowered.includes("from `users`")) return userRows;
	return notificationRows;
}

function mockDefaultRows() {
	mocks.query.mockImplementation(async (query: string) => ({
		rows: rowsFor(query),
	}));
}

function makeRequest(search = "") {
	return {
		nextUrl: new URL(`http://localhost/api/notifications${search}`),
	} as unknown as NextRequest;
}

function capturedCalls() {
	return mocks.query.mock.calls.map((call) => ({
		sql: String(call[0] ?? ""),
		params: call[1],
	}));
}

function listCallText() {
	const call = capturedCalls().find(({ sql }) => {
		const lowered = sql.toLowerCase();
		return (
			lowered.includes("from `notifications`") && !lowered.includes("count(*)")
		);
	});
	return call ? `${call.sql} ${JSON.stringify(call.params ?? [])}` : "";
}

function userCallTexts() {
	return capturedCalls()
		.filter(({ sql }) => sql.toLowerCase().includes("from `users`"))
		.map(({ sql, params }) => `${sql} ${JSON.stringify(params ?? [])}`);
}

beforeEach(() => {
	mocks.query.mockReset();
	mocks.avatarCalls.length = 0;
});

describe("GET /api/notifications", () => {
	it("issues the list and count queries in one round trip", async () => {
		const pending: Array<() => void> = [];
		const bothIssued = Promise.withResolvers<void>();
		mocks.query.mockImplementation((query: string) => {
			if (query.toLowerCase().includes("from `users`"))
				return Promise.resolve({ rows: rowsFor(query) });
			return new Promise((resolve) => {
				pending.push(() => resolve({ rows: rowsFor(query) }));
				if (pending.length === 2) bothIssued.resolve();
			});
		});

		const response = GET(makeRequest());
		await bothIssued.promise;
		for (const release of pending.splice(0)) release();
		const body = await (await response).json();

		expect(mocks.query).toHaveBeenCalledTimes(3);
		expect(body.count).toEqual({ view: 4, comment: 2, reply: 0, reaction: 0 });
		expect(body.notifications).toEqual([
			expect.objectContaining({
				id: "notification-1",
				type: "comment",
				author: { id: "author-1", name: "Author", avatar: "signed:avatar.png" },
			}),
			expect.objectContaining({
				id: "notification-3",
				type: "comment",
				author: { id: "author-1", name: "Author", avatar: "signed:avatar.png" },
			}),
			expect.objectContaining({
				id: "notification-2",
				type: "anon_view",
				anonName: "Fox",
			}),
		]);
		expect(mocks.avatarCalls).toEqual(["avatar.png"]);
	});

	it("skips malformed notification rows instead of failing the feed", async () => {
		const errorSpy = vi.spyOn(console, "error").mockImplementation(() => {});
		try {
			mocks.query.mockImplementation(async (query: string) => ({
				rows: rowsFor(query, [
					[
						"notification-bad-comment",
						"comment",
						{ videoId: "video-1", authorId: "author-1" },
						null,
						createdAt,
					],
					["notification-bad-anon", "anon_view", null, null, createdAt],
					...defaultNotificationRows,
				]),
			}));

			const response = await GET(makeRequest());
			const body = await response.json();

			expect(response.status).toBe(200);
			expect(body.notifications).toEqual([
				expect.objectContaining({ id: "notification-1", type: "comment" }),
				expect.objectContaining({ id: "notification-3", type: "comment" }),
				expect.objectContaining({ id: "notification-2", type: "anon_view" }),
			]);
			expect(errorSpy).toHaveBeenCalledTimes(2);
			expect(errorSpy).toHaveBeenCalledWith(
				"Invalid notification data:",
				expect.anything(),
			);
		} finally {
			errorSpy.mockRestore();
		}
	});

	it("bounds the page with limit and offset, clamped and defaulted", async () => {
		const cases: Array<{
			search: string;
			limit: number;
			offset: number;
		}> = [
			{ search: "", limit: 100, offset: 0 },
			{ search: "?limit=5", limit: 5, offset: 0 },
			{ search: "?limit=9999", limit: 500, offset: 0 },
			{ search: "?limit=abc", limit: 100, offset: 0 },
			{ search: "?limit=0", limit: 1, offset: 0 },
			{ search: "?offset=200", limit: 100, offset: 200 },
			{ search: "?offset=abc", limit: 100, offset: 0 },
			{ search: "?offset=99999", limit: 100, offset: 10000 },
			{ search: "?limit=5&offset=200", limit: 5, offset: 200 },
		];

		for (const { search, limit, offset } of cases) {
			mocks.query.mockClear();
			mocks.avatarCalls.length = 0;
			mockDefaultRows();
			const response = await GET(makeRequest(search));
			expect(response.status).toBe(200);
			const text = listCallText().toLowerCase();
			expect(text).toContain("limit");
			expect(text).toMatch(new RegExp(`,${limit}(?:,|\\])`));
			if (offset > 0) {
				expect(text).toContain("offset");
				expect(text).toContain(`,${offset}]`);
			} else {
				expect(text).not.toContain("offset");
			}
		}
	});

	it("fetches authors in one separate IN query without a per-row join", async () => {
		mockDefaultRows();
		const response = await GET(makeRequest());
		expect(response.status).toBe(200);

		const listText = listCallText().toLowerCase();
		expect(listText).not.toContain("json_extract");
		expect(listText).not.toContain("left join");
		expect(listText).not.toContain("`users`");
		expect(listText).toContain(
			"order by `notifications`.`createdat` desc, `notifications`.`id` desc",
		);
		expect(listText).not.toContain("`readat` is null");

		const userTexts = userCallTexts();
		expect(userTexts).toHaveLength(1);
		expect(userTexts[0]?.toLowerCase()).toContain("in (");
		expect(userTexts[0]).toContain("author-1");
		expect(userTexts[0]).not.toContain("author-2");
	});

	it("skips the author query when the page is anon-only", async () => {
		const anonRows: unknown[][] = [
			defaultNotificationRows[2] ?? [],
			[
				"notification-4",
				"anon_view",
				{ videoId: "video-2", anonName: "Owl", location: null },
				null,
				createdAt,
			],
		];
		mocks.query.mockImplementation(async (query: string) => ({
			rows: rowsFor(query, anonRows),
		}));

		const response = await GET(makeRequest());
		const body = await response.json();

		expect(response.status).toBe(200);
		expect(userCallTexts()).toEqual([]);
		expect(mocks.query).toHaveBeenCalledTimes(2);
		expect(mocks.avatarCalls).toEqual([]);
		expect(body.notifications).toEqual([
			expect.objectContaining({ id: "notification-2", type: "anon_view" }),
			expect.objectContaining({ id: "notification-4", type: "anon_view" }),
		]);
	});

	it("drops non-anon rows whose author is missing, resolving each avatar once", async () => {
		const rows: unknown[][] = [
			[
				"notification-1",
				"comment",
				{
					videoId: "video-1",
					authorId: "author-1",
					comment: { id: "comment-1", content: "Nice" },
				},
				null,
				createdAt,
			],
			[
				"notification-5",
				"comment",
				{
					videoId: "video-1",
					authorId: "author-2",
					comment: { id: "comment-5", content: "Second" },
				},
				null,
				createdAt,
			],
			[
				"notification-6",
				"comment",
				{
					videoId: "video-1",
					authorId: "author-1",
					comment: { id: "comment-6", content: "Again" },
				},
				null,
				createdAt,
			],
			[
				"notification-7",
				"comment",
				{
					videoId: "video-1",
					authorId: "author-99",
					comment: { id: "comment-7", content: "Ghost" },
				},
				null,
				createdAt,
			],
		];
		mocks.query.mockImplementation(async (query: string) => ({
			rows: rowsFor(query, rows),
		}));

		const response = await GET(makeRequest());
		const body = await response.json();

		expect(response.status).toBe(200);
		expect(body.notifications.map((n: { id: string }) => n.id)).toEqual([
			"notification-1",
			"notification-5",
			"notification-6",
		]);
		expect(mocks.avatarCalls).toEqual(["avatar.png", "avatar2.png"]);
		expect(userCallTexts()).toHaveLength(1);
		expect(userCallTexts()[0]).toContain("author-99");
	});
});
