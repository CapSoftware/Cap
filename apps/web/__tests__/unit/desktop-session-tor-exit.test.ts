import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { resetTorExitListCache } from "@/lib/tor-exit-gate";

const state = vi.hoisted(() => ({ inserted: 0 }));

vi.mock("@cap/database", () => {
	const tx = {
		select: () => ({
			from: () => ({
				where: () =>
					Object.assign(Promise.resolve([{ total: 0 }]), {
						for: async () => [{ authSessionVersion: 1 }],
						orderBy: () => ({ limit: () => ({ offset: async () => [] }) }),
					}),
			}),
		}),
		insert: () => ({
			values: async () => {
				state.inserted += 1;
			},
		}),
		delete: () => ({ where: async () => {} }),
	};
	return {
		db: () => ({
			...tx,
			transaction: async (callback: (value: typeof tx) => Promise<unknown>) =>
				callback(tx),
		}),
	};
});
vi.mock("@/lib/rate-limit", async (importOriginal) => ({
	...(await importOriginal<typeof import("@/lib/rate-limit")>()),
	isRateLimited: async () => false,
}));
vi.mock("@cap/database/auth/session", () => ({
	getBrowserCredentialSession: async () => ({
		id: "user-1",
		authSessionVersion: 1,
	}),
	getCurrentUser: async () => ({
		id: "user-1",
		email: "person@example.test",
	}),
}));
vi.mock("@cap/database/auth/auth-options", () => ({
	decodeSessionToken: vi.fn(),
}));
vi.mock("@cap/env", () => ({
	serverEnv: () => ({
		NEXTAUTH_SECRET: "secret",
		WEB_URL: "https://cap.example",
		CAP_TOR_EXIT_GATE: "deny",
	}),
}));

const LISTED = "198.51.100.7";
const UNLISTED = "203.0.113.20";
const list = [
	...Array.from({ length: 60 }, (_, i) => `192.0.2.${i + 1}`),
	LISTED,
].join("\n");

const { app } = await import("@/app/api/desktop/[...route]/session");

const requestConsent = (address: string) =>
	app.request(
		"https://cap.example/request?type=api_key&platform=web&port=49152",
		{ headers: { "x-real-ip": address } },
	);

const approveSignIn = (address: string) =>
	app.request("https://cap.example/approve", {
		method: "POST",
		headers: { "x-real-ip": address, "Sec-Fetch-Site": "same-origin" },
		body: new URLSearchParams({
			type: "api_key",
			platform: "web",
			port: "49152",
			accountId: "user-1",
		}),
	});

beforeEach(() => {
	state.inserted = 0;
	resetTorExitListCache();
	vi.stubEnv("VERCEL", "1");
	vi.stubGlobal(
		"fetch",
		vi.fn(async () => new Response(list)),
	);
	vi.spyOn(console, "warn").mockImplementation(() => {});
});

afterEach(() => {
	vi.unstubAllGlobals();
	vi.unstubAllEnvs();
});

describe("desktop session request", () => {
	it.each([
		["consent", requestConsent, 302],
		["approval", approveSignIn, 303],
	] as const)(
		"shows the blocked notice and creates no key from a Tor exit during %s",
		async (_phase, request, status) => {
			const response = await request(LISTED);

			expect(response.status).toBe(status);
			const location = new URL(response.headers.get("location") ?? "");
			expect(location.pathname).toBe("/login");
			expect(location.searchParams.get("error")).toBe("SignupBlocked");
			expect(state.inserted).toBe(0);
		},
	);

	it("issues a key after approval from another address", async () => {
		const consent = await requestConsent(UNLISTED);
		expect(consent.status).toBe(200);
		expect(state.inserted).toBe(0);

		const response = await approveSignIn(UNLISTED);

		expect(response.status).toBe(303);
		const location = new URL(response.headers.get("location") ?? "");
		expect(location.hostname).toBe("127.0.0.1");
		expect(location.searchParams.get("api_key")).toMatch(/^[0-9a-f-]{36}$/);
		expect(state.inserted).toBe(1);
	});
});
