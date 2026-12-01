import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	db: vi.fn(),
	getBrowserCredentialSession: vi.fn(),
	getCurrentUser: vi.fn(),
}));

vi.mock("@cap/database", () => ({ db: mocks.db }));
vi.mock("@/lib/rate-limit", async (importOriginal) => ({
	...(await importOriginal<typeof import("@/lib/rate-limit")>()),
	isRateLimited: async () => false,
}));
vi.mock("@cap/database/auth/session", () => ({
	getBrowserCredentialSession: mocks.getBrowserCredentialSession,
	getCurrentUser: mocks.getCurrentUser,
}));
vi.mock("@cap/database/auth/auth-options", () => ({
	decodeSessionToken: vi.fn(),
}));
vi.mock("@cap/env", () => ({
	serverEnv: () => ({
		NEXTAUTH_SECRET: "secret",
		WEB_URL: "https://cap.example",
	}),
}));

const WELL_FORMED = "abcdefghijklmnopqrstuvwxyz012345";
const { app } = await import("@/app/api/desktop/[...route]/session");

const request = (query: string) =>
	app.request(`https://cap.example/request?${query}`);

beforeEach(() => {
	vi.clearAllMocks();
	mocks.getCurrentUser.mockResolvedValue(null);
});

describe("desktop sign-in state across browser requests", () => {
	it("rejects a malformed state before looking up the consent account", async () => {
		const res = await request("type=api_key&state=x");
		expect(res.status).toBe(400);
		expect(mocks.getCurrentUser).not.toHaveBeenCalled();
		expect(mocks.db).not.toHaveBeenCalled();
	});

	it("carries valid state through the login continuation", async () => {
		const res = await request(
			`type=api_key&platform=web&port=49152&state=${WELL_FORMED}`,
		);
		const login = new URL(res.headers.get("location") ?? "");
		const continuation = new URL(login.searchParams.get("next") ?? "");

		expect(res.status).toBe(302);
		expect(login.pathname).toBe("/login");
		expect(continuation.pathname).toBe("/request");
		expect(continuation.searchParams.get("state")).toBe(WELL_FORMED);
		expect(continuation.searchParams.get("port")).toBe("49152");
	});

	it("validates state again at approval before issuing credentials", async () => {
		const res = await app.request("https://cap.example/approve", {
			method: "POST",
			headers: { "Sec-Fetch-Site": "same-origin" },
			body: new URLSearchParams({
				type: "api_key",
				platform: "web",
				port: "49152",
				accountId: "user-1",
				state: "x",
			}),
		});

		expect(res.status).toBe(400);
		expect(mocks.getBrowserCredentialSession).not.toHaveBeenCalled();
		expect(mocks.db).not.toHaveBeenCalled();
	});
});
