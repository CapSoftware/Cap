import { NextRequest } from "next/server";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { proxy } from "../../proxy";

const state = vi.hoisted(() => ({
	fail: false,
	selectArgs: [] as Array<Record<string, unknown> | undefined>,
	selectCount: 0,
	verified: new Map<string, boolean>(),
}));

vi.mock("@cap/database", () => ({
	db: () => ({
		select: (fields?: Record<string, unknown>) => {
			state.selectCount += 1;
			state.selectArgs.push(fields);
			return {
				from: () => ({
					where: async (condition: { value: unknown }) => {
						if (state.fail) throw new Error("database unavailable");
						const hostname = String(condition.value);
						if (!state.verified.has(hostname)) return [];
						return state.verified.get(hostname)
							? [{ domainVerified: new Date(0) }]
							: [{ domainVerified: null }];
					},
					innerJoin: () => ({
						where: async () => [],
					}),
				}),
			};
		},
	}),
}));

vi.mock("@cap/database/schema", () => ({
	organizations: {
		customDomain: "customDomainColumn",
		domainVerified: "domainVerifiedColumn",
	},
	developerAppDomains: {},
	developerVideos: {},
}));

vi.mock("drizzle-orm", () => ({
	eq: (column: unknown, value: unknown) => ({ column, value }),
}));

vi.mock("@cap/env", () => ({
	buildEnv: { NEXT_PUBLIC_IS_CAP: "true" },
	serverEnv: () => ({
		WEB_URL: "https://cap.so",
		VERCEL_URL_HOST: undefined,
		VERCEL_BRANCH_URL_HOST: undefined,
		VERCEL_PROJECT_PRODUCTION_URL_HOST: undefined,
	}),
}));

vi.mock("next/navigation", () => ({
	notFound: () => {
		throw new Error("NEXT_NOT_FOUND");
	},
}));

const send = (host: string, headers: Record<string, string> = {}) =>
	proxy(new NextRequest(`https://${host}/s/video123`, { headers }));

const sendMany = async (
	host: string,
	times: number,
	headers: Record<string, string> = {},
) => {
	const responses = [];
	for (let i = 0; i < times; i++) {
		responses.push(await send(host, headers));
	}
	return responses;
};

beforeEach(() => {
	state.fail = false;
	state.selectArgs = [];
	state.selectCount = 0;
	state.verified = new Map<string, boolean>();
	vi.spyOn(console, "error").mockImplementation(() => {});
});

afterEach(() => {
	vi.restoreAllMocks();
	vi.useRealTimers();
});

describe("proxy custom-domain verification", () => {
	it("checks an unknown hostname against the database once for 200 requests", async () => {
		const responses = await sendMany("unknown-cache.example.com", 200);
		expect(state.selectCount).toBe(1);
		for (const response of responses) {
			expect(response.status).toBe(307);
			expect(response.headers.get("location")).toBe(
				"https://cap.so/s/video123",
			);
		}
	});

	it("checks an unverified hostname against the database once for 200 requests", async () => {
		state.verified.set("unverified-cache.example.com", false);
		const responses = await sendMany("unverified-cache.example.com", 200);
		expect(state.selectCount).toBe(1);
		for (const response of responses) {
			expect(response.status).toBe(307);
			expect(response.headers.get("location")).toBe(
				"https://cap.so/s/video123",
			);
		}
	});

	it("checks a verified hostname once for 200 requests and still sets the cookie", async () => {
		state.verified.set("verified-cache.example.com", true);
		const responses = await sendMany("verified-cache.example.com", 200);
		expect(state.selectCount).toBe(1);
		for (const response of responses) {
			expect(response.status).toBe(200);
			expect(
				response.headers
					.getSetCookie()
					.some((cookie) =>
						cookie.startsWith("verified_domain=verified-cache.example.com"),
					),
			).toBe(true);
			expect(response.headers.get("x-pathname")).toBe("/s/video123");
		}
	});

	it("checks two hostnames against the database once each", async () => {
		state.verified.set("two-a.example.com", true);
		await sendMany("two-a.example.com", 3);
		expect(state.selectCount).toBe(1);
		await sendMany("two-b.example.com", 3);
		expect(state.selectCount).toBe(2);
	});

	it("rechecks a hostname after the cache entry expires", async () => {
		state.verified.set("ttl.example.com", true);
		let now = Date.now();
		const nowSpy = vi.spyOn(Date, "now").mockImplementation(() => now);

		await send("ttl.example.com");
		expect(state.selectCount).toBe(1);
		await send("ttl.example.com");
		expect(state.selectCount).toBe(1);

		now += 601_000;
		await send("ttl.example.com");
		expect(state.selectCount).toBe(2);
		await send("ttl.example.com");
		expect(state.selectCount).toBe(2);

		nowSpy.mockRestore();
	});

	it("selects only the domainVerified column", async () => {
		state.verified.set("projection.example.com", true);
		await send("projection.example.com");
		expect(state.selectCount).toBe(1);
		expect(state.selectArgs[0]).toMatchObject({
			domainVerified: "domainVerifiedColumn",
		});
	});

	it("does not cache a failed lookup", async () => {
		state.verified.set("error-cache.example.com", true);
		state.fail = true;
		await expect(send("error-cache.example.com")).rejects.toThrow(
			"NEXT_NOT_FOUND",
		);
		expect(state.selectCount).toBe(1);

		state.fail = false;
		const retried = await send("error-cache.example.com");
		expect(retried.status).toBe(200);
		expect(state.selectCount).toBe(2);

		await send("error-cache.example.com");
		expect(state.selectCount).toBe(2);
	});

	it("serves a request with a matching verified_domain cookie without a lookup", async () => {
		const response = await send("cookie-cache.example.com", {
			cookie: "verified_domain=cookie-cache.example.com",
		});
		expect(response.status).toBe(200);
		expect(state.selectCount).toBe(0);
	});
});
