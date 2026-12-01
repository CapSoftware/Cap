import type { HttpApi } from "@effect/platform";
import type { Context, Layer as EffectLayer } from "effect";
import {
	afterAll,
	afterEach,
	beforeAll,
	beforeEach,
	describe,
	expect,
	it,
	vi,
} from "vitest";
import { resetTorExitListCache } from "@/lib/tor-exit-gate";

const mocks = vi.hoisted(() => ({
	isRateLimited: vi.fn<(ruleId: string, opts?: unknown) => Promise<boolean>>(),
	sendEmail: vi.fn(async () => {}),
	getServerSession: vi.fn<() => Promise<{ user: { id: string } } | null>>(),
	getBrowserCredentialSession:
		vi.fn<() => Promise<{ id: string; authSessionVersion: number } | null>>(),
	lockAccount: vi.fn(async () => [{ authSessionVersion: 3 }]),
	deleteMobileKeys: vi.fn(async () => undefined),
	insertMobileKey: vi.fn(async () => undefined),
	databaseCalls: 0,
	dispose: async () => {},
}));

vi.mock("server-only", () => ({}));
vi.mock("next/cache", () => ({ revalidatePath: vi.fn() }));
vi.mock("@/lib/rate-limit", async (importOriginal) => ({
	...(await importOriginal<typeof import("@/lib/rate-limit")>()),
	isRateLimited: mocks.isRateLimited,
}));
vi.mock("@cap/database/emails/config", () => ({
	sendEmail: mocks.sendEmail,
	getEmailDeliveryStatus: () => ({ configured: true }),
}));
vi.mock("@cap/env", async (importOriginal) => {
	const original = await importOriginal<typeof import("@cap/env")>();
	return {
		...original,
		serverEnv: () => ({
			...original.serverEnv(),
			CAP_TOR_EXIT_GATE: "deny",
		}),
	};
});
vi.mock("@cap/database/auth/disposable-signup", () => ({
	isDisposableEmailSignup: vi.fn(async () => false),
}));
vi.mock("@/lib/account-deletion-request", () => ({
	createAccountDeletionRequest: vi.fn(),
	createMobileContentReport: vi.fn(),
	hasPendingAccountDeletion: vi.fn(async () => false),
}));
vi.mock("@cap/database/auth/auth-options", () => ({
	authOptions: () => ({ adapter: {} }),
	getServerSession: mocks.getServerSession,
}));
vi.mock("@cap/database/auth/session", async (importOriginal) => ({
	...(await importOriginal<typeof import("@cap/database/auth/session")>()),
	getBrowserCredentialSession: mocks.getBrowserCredentialSession,
}));

vi.mock("@/lib/server", async () => {
	const { Database, Videos } = await import("@cap/web-backend");
	const { DatabaseError, HttpAuthMiddleware } = await import("@cap/web-domain");
	const { HttpApiBuilder, HttpServer } = await import("@effect/platform");
	const { Effect, Layer } = await import("effect");

	const transaction = {
		select: () => ({
			from: () => ({
				where: () => ({ limit: () => ({ for: mocks.lockAccount }) }),
			}),
		}),
		delete: () => ({ where: mocks.deleteMobileKeys }),
		insert: () => ({ values: mocks.insertMobileKey }),
	};
	const client = {
		select: () => ({
			from: () => ({
				where: async () => [{ id: "user_123", email: "person@example.com" }],
			}),
		}),
		transaction: (run: (tx: typeof transaction) => Promise<unknown>) =>
			run(transaction),
	};
	type DbClient = import("@cap/web-backend").DbClient;
	const database = Layer.succeed(
		Database,
		Database.make({
			use: (run) => {
				mocks.databaseCalls += 1;
				return Effect.tryPromise({
					try: () => run(client as unknown as DbClient),
					catch: (cause) => new DatabaseError({ cause }),
				});
			},
		}),
	);
	const videos = Layer.succeed(
		Videos,
		{} as unknown as Context.Tag.Service<typeof Videos>,
	);
	const auth = Layer.succeed(HttpAuthMiddleware, Effect.die("unused"));

	return {
		apiToHandler: (
			api: EffectLayer.Layer<
				HttpApi.Api,
				never,
				| Context.Tag.Identifier<typeof Database>
				| Context.Tag.Identifier<typeof Videos>
				| Context.Tag.Identifier<typeof HttpAuthMiddleware>
			>,
		) => {
			const handler = api.pipe(
				Layer.provideMerge(auth),
				Layer.provideMerge(database),
				Layer.provideMerge(videos),
				Layer.merge(HttpServer.layerContext),
				HttpApiBuilder.toWebHandler,
			);
			mocks.dispose = handler.dispose;
			return handler.handler;
		},
	};
});

const LISTED = "198.51.100.7";
const UNLISTED = "203.0.113.20";
const list = [
	...Array.from({ length: 60 }, (_, i) => `192.0.2.${i + 1}`),
	LISTED,
].join("\n");

describe("mobile session authentication", () => {
	let GET: typeof import("@/app/api/mobile/[...route]/route").GET;
	let POST: typeof import("@/app/api/mobile/[...route]/route").POST;

	beforeAll(async () => {
		Object.assign(process.env, {
			NEXT_PUBLIC_WEB_URL: "http://localhost",
			WEB_URL: "http://localhost",
			DATABASE_URL: "mysql://unused:unused@127.0.0.1:3306/unused",
			NEXTAUTH_SECRET: "synthetic-test-secret-that-is-long-enough",
			NEXTAUTH_URL: "http://localhost",
			CAP_AWS_BUCKET: "synthetic",
			CAP_AWS_REGION: "us-east-1",
			CAP_AWS_ACCESS_KEY: "synthetic",
			CAP_AWS_SECRET_KEY: "synthetic",
			RESEND_API_KEY: "synthetic",
			NODE_ENV: "test",
		});
		({ GET, POST } = await import("@/app/api/mobile/[...route]/route"));
	});

	beforeEach(() => {
		resetTorExitListCache();
		mocks.isRateLimited.mockReset().mockResolvedValue(true);
		mocks.sendEmail.mockClear();
		mocks.getServerSession.mockReset().mockResolvedValue(null);
		mocks.getBrowserCredentialSession.mockReset().mockResolvedValue(null);
		mocks.lockAccount
			.mockReset()
			.mockResolvedValue([{ authSessionVersion: 3 }]);
		mocks.deleteMobileKeys.mockClear();
		mocks.insertMobileKey.mockClear();
		mocks.databaseCalls = 0;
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

	afterAll(() => mocks.dispose());

	const post = (path: string, address: string, body: unknown) =>
		POST(
			new Request(`http://localhost/api/mobile/session/email/${path}`, {
				method: "POST",
				headers: { "Content-Type": "application/json", "x-real-ip": address },
				body: JSON.stringify(body),
			}),
		);

	const requestSession = (address: string, redirectUri?: string) => {
		const url = new URL("http://localhost/api/mobile/session/request");
		url.searchParams.set("provider", "google");
		if (redirectUri) url.searchParams.set("redirectUri", redirectUri);
		return GET(new Request(url, { headers: { "x-real-ip": address } }));
	};

	const approveSession = (
		headers: Record<string, string>,
		redirectUri?: string,
		options?: { address?: string; provider?: "apple" | "google" },
	) =>
		POST(
			new Request("http://localhost/api/mobile/session/approve", {
				method: "POST",
				headers: { "x-real-ip": options?.address ?? UNLISTED, ...headers },
				body: new URLSearchParams({
					accountId: "user_123",
					...(redirectUri ? { redirectUri } : {}),
					...(options?.provider ? { provider: options.provider } : {}),
				}),
			}),
		);

	it("refuses an email code request before rate limits or email", async () => {
		const response = await post("request", LISTED, {
			email: "person@example.com",
		});

		expect(response.status).toBe(403);
		expect(mocks.isRateLimited).not.toHaveBeenCalled();
		expect(mocks.sendEmail).not.toHaveBeenCalled();
	});

	it("refuses an email code verification before any lookup", async () => {
		const response = await post("verify", LISTED, {
			email: "person@example.com",
			code: "123456",
		});

		expect(response.status).toBe(403);
		expect(mocks.isRateLimited).not.toHaveBeenCalled();
		expect(mocks.databaseCalls).toBe(0);
	});

	it("passes other addresses on to the next check", async () => {
		const request = await post("request", UNLISTED, {
			email: "person@example.com",
		});
		const verify = await post("verify", UNLISTED, {
			email: "person@example.com",
			code: "123456",
		});

		expect(request.status).toBe(429);
		expect(verify.status).toBe(429);
		expect(mocks.isRateLimited).toHaveBeenCalledTimes(2);
	});

	it("redirects a session request to the blocked notice", async () => {
		const response = await requestSession(LISTED);

		expect(response.status).toBe(302);
		const location = new URL(response.headers.get("location") ?? "");
		expect(location.pathname).toBe("/login");
		expect(location.searchParams.get("error")).toBe("SignupBlocked");
	});

	it("sends other addresses to the normal sign-in page", async () => {
		const response = await requestSession(UNLISTED);

		expect(response.status).toBe(302);
		const location = new URL(response.headers.get("location") ?? "");
		expect(location.pathname).toBe("/login");
		expect(location.searchParams.get("error")).toBeNull();
	});

	it.each([undefined, "cap://auth"])(
		"renders consent without replacing an existing mobile key for callback %s",
		async (redirectUri) => {
			mocks.getServerSession.mockResolvedValue({ user: { id: "user_123" } });
			const response = await requestSession(UNLISTED, redirectUri);
			const html = await response.text();

			expect(response.status).toBe(200);
			expect(response.headers.get("cache-control")).toBe("private, no-store");
			expect(response.headers.get("referrer-policy")).toBe("same-origin");
			expect(response.headers.get("content-security-policy")).toContain(
				"frame-ancestors 'none'",
			);
			expect(html).toContain('<form method="post" action="approve">');
			expect(html).toContain('name="accountId" value="user_123"');
			expect(html).toContain('name="provider" value="google"');
			expect(html.includes('name="redirectUri"')).toBe(Boolean(redirectUri));
			expect(mocks.deleteMobileKeys).not.toHaveBeenCalled();
			expect(mocks.insertMobileKey).not.toHaveBeenCalled();
		},
	);

	it.each(["cross-site", "same-site", "none"])(
		"refuses approval from a %s browser context before accessing the account",
		async (site) => {
			const response = await approveSession({ "sec-fetch-site": site });

			expect(response.status).toBe(403);
			expect(mocks.getBrowserCredentialSession).not.toHaveBeenCalled();
			expect(mocks.databaseCalls).toBe(0);
		},
	);

	it("requires an Origin match when Fetch Metadata is absent", async () => {
		const response = await approveSession({});

		expect(response.status).toBe(403);
		expect(mocks.getBrowserCredentialSession).not.toHaveBeenCalled();
	});

	it("refuses approval from a Tor exit before accessing the account", async () => {
		const response = await approveSession(
			{ "sec-fetch-site": "same-origin" },
			"cap://auth",
			{ address: LISTED },
		);

		expect(response.status).toBe(403);
		expect(mocks.getBrowserCredentialSession).not.toHaveBeenCalled();
	});

	it("delivers the approved key through the existing mobile callback", async () => {
		mocks.getBrowserCredentialSession.mockResolvedValue({
			id: "user_123",
			authSessionVersion: 3,
		});
		const response = await approveSession(
			{ "sec-fetch-site": "same-origin" },
			"cap://auth",
		);

		expect(response.status).toBe(303);
		expect(response.headers.get("cache-control")).toBe("private, no-store");
		expect(response.headers.get("referrer-policy")).toBe("no-referrer");
		const location = new URL(response.headers.get("location") ?? "");
		expect(location.protocol).toBe("cap:");
		expect(location.hostname).toBe("auth");
		expect(location.searchParams.get("user_id")).toBe("user_123");
		expect(mocks.deleteMobileKeys).toHaveBeenCalledTimes(1);
		expect(mocks.insertMobileKey).toHaveBeenCalledExactlyOnceWith({
			id: location.searchParams.get("api_key"),
			userId: "user_123",
			source: "mobile",
		});
	});

	it("returns JSON after same-origin approval without a callback", async () => {
		mocks.getBrowserCredentialSession.mockResolvedValue({
			id: "user_123",
			authSessionVersion: 3,
		});
		const response = await approveSession({ origin: "http://localhost" });

		expect(response.status).toBe(200);
		expect(response.headers.get("cache-control")).toBe("private, no-store");
		expect(await response.json()).toEqual({
			type: "api_key",
			apiKey: expect.any(String),
			userId: "user_123",
		});
		expect(mocks.deleteMobileKeys).toHaveBeenCalledTimes(1);
	});

	it("leaves the current mobile key intact when the browser session was revoked", async () => {
		mocks.getBrowserCredentialSession.mockResolvedValue({
			id: "user_123",
			authSessionVersion: 2,
		});
		const response = await approveSession({ "sec-fetch-site": "same-origin" });

		expect(response.status).toBe(403);
		expect(mocks.lockAccount).toHaveBeenCalledExactlyOnceWith("update");
		expect(mocks.deleteMobileKeys).not.toHaveBeenCalled();
		expect(mocks.insertMobileKey).not.toHaveBeenCalled();
	});

	it("asks for new consent after the browser switches accounts", async () => {
		mocks.getBrowserCredentialSession.mockResolvedValue({
			id: "user_456",
			authSessionVersion: 3,
		});
		const response = await approveSession(
			{ "sec-fetch-site": "same-origin" },
			"cap://auth",
			{ provider: "google" },
		);

		expect(response.status).toBe(303);
		const restartUrl = new URL(response.headers.get("location") ?? "");
		expect(restartUrl.origin).toBe("http://localhost");
		expect(restartUrl.pathname).toBe("/api/mobile/session/request");
		expect(restartUrl.searchParams.get("redirectUri")).toBe("cap://auth");
		expect(restartUrl.searchParams.get("provider")).toBeNull();
		expect(mocks.databaseCalls).toBe(0);
	});

	it.each(["apple", "google"] as const)(
		"restarts %s authentication after the consent session expires",
		async (provider) => {
			const response = await approveSession(
				{ "sec-fetch-site": "same-origin" },
				"cap://auth",
				{ provider },
			);

			expect(response.status).toBe(303);
			const restartUrl = new URL(response.headers.get("location") ?? "");
			const restart = await GET(
				new Request(restartUrl, { headers: { "x-real-ip": UNLISTED } }),
			);

			expect(restart.status).toBe(302);
			const login = new URL(restart.headers.get("location") ?? "");
			expect(login.pathname).toBe("/login");
			expect(login.searchParams.get("mobileProvider")).toBe(provider);
			const continuation = new URL(login.searchParams.get("next") ?? "");
			expect(continuation.searchParams.get("redirectUri")).toBe("cap://auth");
			expect(mocks.deleteMobileKeys).not.toHaveBeenCalled();
			expect(mocks.insertMobileKey).not.toHaveBeenCalled();
		},
	);

	it("rejects an unsupported callback before replacing the mobile key", async () => {
		const response = await approveSession(
			{ "sec-fetch-site": "same-origin" },
			"cap://settings",
		);

		expect(response.status).toBe(400);
		expect(mocks.getBrowserCredentialSession).not.toHaveBeenCalled();
		expect(mocks.deleteMobileKeys).not.toHaveBeenCalled();
	});
});
