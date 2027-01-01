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

type NotificationTypeKey =
	| "comment"
	| "reply"
	| "reaction"
	| "view"
	| "anon_view";
type NotificationFixture = Record<NotificationTypeKey, unknown[][]>;

function commentRow(id: string, authorId: string, rowCreatedAt = createdAt) {
	return [
		id,
		"comment",
		{
			videoId: "video-1",
			authorId,
			comment: { id: `comment-${id}`, content: "Nice" },
		},
		null,
		rowCreatedAt,
	];
}

const defaultFixture: NotificationFixture = {
	comment: [
		commentRow("notification-3", "author-1", createdAt),
		commentRow("notification-1", "author-1", createdAt),
	],
	reply: [],
	reaction: [],
	view: [],
	anon_view: [
		[
			"notification-2",
			"anon_view",
			{ videoId: "video-1", anonName: "Fox", location: null },
			null,
			createdAt,
		],
	],
};

const defaultUserRows: unknown[][] = [
	["author-1", "Author", "avatar.png"],
	["author-2", "Second Author", "avatar2.png"],
];

const defaultCountRows: unknown[][] = [
	["comment", 2],
	["view", 1],
	["anon_view", 3],
];

function rowsFor(
	query: string,
	params: unknown[] = [],
	fixture: NotificationFixture = defaultFixture,
	userRows: unknown[][] = defaultUserRows,
	countRows: unknown[][] = defaultCountRows,
) {
	const lowered = query.toLowerCase();
	if (lowered.includes("count(*)")) return countRows;
	if (lowered.includes("from `users`")) return userRows;
	const typeParams = params.filter(
		(param): param is NotificationTypeKey =>
			typeof param === "string" && param in fixture,
	);
	if (typeParams.includes("view") && typeParams.includes("anon_view"))
		return [...fixture.view, ...fixture.anon_view].sort((a, b) => {
			const byCreatedAt =
				String(b[4]) < String(a[4]) ? -1 : String(b[4]) > String(a[4]) ? 1 : 0;
			if (byCreatedAt !== 0) return byCreatedAt;
			return String(a[0]) < String(b[0]) ? 1 : -1;
		});
	const [onlyType] = typeParams;
	return onlyType ? fixture[onlyType] : [];
}

function mockDefaultRows() {
	mocks.query.mockImplementation(async (query: string, params: unknown[]) => ({
		rows: rowsFor(query, params),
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

function listCallTexts() {
	return capturedCalls()
		.filter(({ sql }) => {
			const lowered = sql.toLowerCase();
			return (
				lowered.includes("from `notifications`") &&
				!lowered.includes("count(*)")
			);
		})
		.map(({ sql, params }) => `${sql} ${JSON.stringify(params ?? [])}`);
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
	it("issues the group and count queries in one round trip", async () => {
		const pending: Array<() => void> = [];
		const allIssued = Promise.withResolvers<void>();
		mocks.query.mockImplementation((query: string, params: unknown[]) => {
			if (query.toLowerCase().includes("from `users`"))
				return Promise.resolve({ rows: rowsFor(query, params) });
			return new Promise((resolve) => {
				pending.push(() => resolve({ rows: rowsFor(query, params) }));
				if (pending.length === 5) allIssued.resolve();
			});
		});

		const response = GET(makeRequest());
		await allIssued.promise;
		for (const release of pending.splice(0)) release();
		const body = await (await response).json();

		expect(mocks.query).toHaveBeenCalledTimes(6);
		expect(body.count).toEqual({ view: 4, comment: 2, reply: 0, reaction: 0 });
		expect(body.notifications).toEqual([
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
			expect.objectContaining({
				id: "notification-1",
				type: "comment",
				author: { id: "author-1", name: "Author", avatar: "signed:avatar.png" },
			}),
		]);
		expect(mocks.avatarCalls).toEqual(["avatar.png"]);
	});

	it("keeps a counted comment reachable behind 100 newer anon views", async () => {
		const anonRows: unknown[][] = Array.from({ length: 100 }, (_, i) => {
			const rowCreatedAt = new Date(Date.UTC(2026, 10, 2, 10, i))
				.toISOString()
				.slice(0, 19)
				.replace("T", " ");
			return [
				`anon-${i}`,
				"anon_view",
				{ videoId: "video-1", anonName: `Anon${i}`, location: null },
				null,
				rowCreatedAt,
			];
		}).reverse();
		const fixture: NotificationFixture = {
			...defaultFixture,
			comment: [commentRow("older-comment", "author-1")],
			anon_view: anonRows,
		};
		mocks.query.mockImplementation(
			async (query: string, params: unknown[]) => ({
				rows: rowsFor(query, params, fixture, defaultUserRows, [
					["comment", 1],
					["anon_view", 100],
				]),
			}),
		);

		const response = await GET(makeRequest());
		const body = await response.json();

		expect(response.status).toBe(200);
		expect(body.count).toEqual({
			view: 100,
			comment: 1,
			reply: 0,
			reaction: 0,
		});
		expect(body.notifications).toHaveLength(101);
		expect(body.notifications[0]).toEqual(
			expect.objectContaining({ id: "anon-99", type: "anon_view" }),
		);
		expect(body.notifications[100]).toEqual(
			expect.objectContaining({ id: "older-comment", type: "comment" }),
		);
		expect(body.notifications).toContainEqual(
			expect.objectContaining({ id: "older-comment", type: "comment" }),
		);
	});

	it("skips malformed notification rows instead of failing the feed", async () => {
		const errorSpy = vi.spyOn(console, "error").mockImplementation(() => {});
		try {
			const fixture: NotificationFixture = {
				...defaultFixture,
				comment: [
					[
						"notification-bad-comment",
						"comment",
						{ videoId: "video-1", authorId: "author-1" },
						null,
						createdAt,
					],
					...defaultFixture.comment,
				],
				anon_view: [
					["notification-bad-anon", "anon_view", null, null, createdAt],
					...defaultFixture.anon_view,
				],
			};
			mocks.query.mockImplementation(
				async (query: string, params: unknown[]) => ({
					rows: rowsFor(query, params, fixture),
				}),
			);

			const response = await GET(makeRequest());
			const body = await response.json();

			expect(response.status).toBe(200);
			expect(body.notifications).toEqual([
				expect.objectContaining({ id: "notification-3", type: "comment" }),
				expect.objectContaining({ id: "notification-2", type: "anon_view" }),
				expect.objectContaining({ id: "notification-1", type: "comment" }),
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

	it("bounds each group page with limit and offset, clamped and defaulted", async () => {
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
			const texts = listCallTexts();
			expect(texts).toHaveLength(4);
			for (const text of texts) {
				const lowered = text.toLowerCase();
				expect(lowered).toContain("limit");
				expect(lowered).toMatch(new RegExp(`,${limit}(?:,|\\])`));
				expect(lowered).toContain(
					"order by `notifications`.`createdat` desc, `notifications`.`id` desc",
				);
				expect(lowered).not.toContain("`readat` is null");
				if (offset > 0) {
					expect(lowered).toContain("offset");
					expect(lowered).toContain(`,${offset}]`);
				} else {
					expect(lowered).not.toContain("offset");
				}
			}
		}
	});

	it("fetches authors in one separate IN query without a per-row join", async () => {
		mockDefaultRows();
		const response = await GET(makeRequest());
		expect(response.status).toBe(200);

		for (const text of listCallTexts()) {
			const lowered = text.toLowerCase();
			expect(lowered).not.toContain("json_extract");
			expect(lowered).not.toContain("left join");
			expect(lowered).not.toContain("`users`");
			expect(lowered).toContain(
				"order by `notifications`.`createdat` desc, `notifications`.`id` desc",
			);
			expect(lowered).not.toContain("`readat` is null");
		}

		const userTexts = userCallTexts();
		expect(userTexts).toHaveLength(1);
		expect(userTexts[0]?.toLowerCase()).toContain("in (");
		expect(userTexts[0]).toContain("author-1");
		expect(userTexts[0]).not.toContain("author-2");
	});

	it("skips the author query when the page is anon-only", async () => {
		const fixture: NotificationFixture = {
			...defaultFixture,
			comment: [],
			anon_view: [
				[
					"notification-4",
					"anon_view",
					{ videoId: "video-2", anonName: "Owl", location: null },
					null,
					createdAt,
				],
				...defaultFixture.anon_view,
			],
		};
		mocks.query.mockImplementation(
			async (query: string, params: unknown[]) => ({
				rows: rowsFor(query, params, fixture),
			}),
		);

		const response = await GET(makeRequest());
		const body = await response.json();

		expect(response.status).toBe(200);
		expect(userCallTexts()).toEqual([]);
		expect(mocks.query).toHaveBeenCalledTimes(5);
		expect(mocks.avatarCalls).toEqual([]);
		expect(body.notifications).toEqual([
			expect.objectContaining({ id: "notification-4", type: "anon_view" }),
			expect.objectContaining({ id: "notification-2", type: "anon_view" }),
		]);
	});

	it("drops non-anon rows whose author is missing, resolving each avatar once", async () => {
		const fixture: NotificationFixture = {
			...defaultFixture,
			comment: [
				commentRow("notification-7", "author-99"),
				commentRow("notification-6", "author-1"),
				commentRow("notification-5", "author-2"),
				commentRow("notification-1", "author-1"),
			],
		};
		mocks.query.mockImplementation(
			async (query: string, params: unknown[]) => ({
				rows: rowsFor(query, params, fixture),
			}),
		);

		const response = await GET(makeRequest());
		const body = await response.json();

		expect(response.status).toBe(200);
		expect(body.notifications.map((n: { id: string }) => n.id)).toEqual([
			"notification-6",
			"notification-5",
			"notification-2",
			"notification-1",
		]);
		expect(mocks.avatarCalls).toEqual(["avatar.png", "avatar2.png"]);
		expect(userCallTexts()).toHaveLength(1);
		expect(userCallTexts()[0]).toContain("author-99");
	});
});
