import type { AuthHooks } from "@cap/database/auth/auth-options";
import { normalizeSignInEmail } from "@cap/database/auth/domain-utils";
import { NextRequest } from "next/server";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { GET, POST } from "@/app/api/auth/[...nextauth]/route";

type RouteContext = { params: Promise<{ nextauth: string[] }> };

const mocks = vi.hoisted(() => ({
	isRateLimited: vi.fn<(ruleId: string, opts?: unknown) => Promise<boolean>>(),
	nextAuth:
		vi.fn<
			(
				request: NextRequest,
				context: RouteContext,
				options: { hooks?: AuthHooks },
			) => Promise<Response>
		>(),
}));

const env = vi.hoisted(() => ({
	WEB_URL: "https://cap.example",
	NEXTAUTH_SECRET: "test-email-route-secret-with-sufficient-entropy",
}));

vi.mock("@cap/env", () => ({ serverEnv: () => env }));
vi.mock("@cap/database/auth/auth-options", () => ({
	authOptions: (_context: unknown, hooks?: AuthHooks) => ({
		providers: [],
		hooks,
	}),
	decodeSessionToken: vi.fn(),
}));
vi.mock("@cap/database/auth/sso", () => ({ getWorkOS: vi.fn() }));
vi.mock("next-auth", () => ({ default: mocks.nextAuth }));
vi.mock("next-auth/jwt", () => ({ getToken: vi.fn(async () => null) }));
vi.mock("@/lib/rate-limit", async (importOriginal) => ({
	...(await importOriginal<typeof import("@/lib/rate-limit")>()),
	isRateLimited: mocks.isRateLimited,
}));

function context(...nextauth: string[]): RouteContext {
	return { params: Promise.resolve({ nextauth }) };
}

function emailSignIn(email: string, extra: Record<string, string> = {}) {
	return new NextRequest(`${env.WEB_URL}/api/auth/signin/email`, {
		method: "POST",
		headers: { "content-type": "application/x-www-form-urlencoded" },
		body: new URLSearchParams({
			email,
			csrfToken: "fixture-csrf-token",
			callbackUrl: "/dashboard",
			json: "true",
			...extra,
		}),
	});
}

function emailCallback(query: Record<string, string>) {
	const url = new URL("/api/auth/callback/email", env.WEB_URL);
	url.search = new URLSearchParams(query).toString();
	return new NextRequest(url);
}

afterEach(() => {
	vi.unstubAllEnvs();
});

beforeEach(() => {
	vi.stubEnv("VERCEL", "1");
	mocks.isRateLimited.mockReset().mockResolvedValue(false);
	mocks.nextAuth
		.mockReset()
		.mockImplementation(async (request, _context, options) => {
			const body = request.method === "POST" ? await request.text() : "";
			const address = normalizeSignInEmail(
				new URLSearchParams(body).get("email"),
			);
			if (address && options.hooks?.onEmailVerificationRequest) {
				const decision =
					await options.hooks.onEmailVerificationRequest(address);
				if (typeof decision === "string") {
					return new URLSearchParams(body).get("json") === "true"
						? Response.json({ url: decision })
						: Response.redirect(decision, 302);
				}
			}
			return Response.json({ handledBy: "next-auth", body });
		});
});

describe("email sign-in requests", () => {
	it("passes an allowed request to NextAuth with its body intact", async () => {
		const response = await POST(
			emailSignIn("person@example.com"),
			context("signin", "email"),
		);

		expect(mocks.nextAuth).toHaveBeenCalledTimes(1);
		const body = (await response.json()) as { body: string };
		expect(new URLSearchParams(body.body).get("email")).toBe(
			"person@example.com",
		);
		expect(mocks.isRateLimited).toHaveBeenCalledTimes(1);
		const [ruleId, opts] = mocks.isRateLimited.mock.calls[0] ?? [];
		expect(ruleId).toBe("rl_auth_otp_send");
		expect((opts as { key: string }).key).toMatch(
			/^email-code-send:[0-9a-f]{64}$/,
		);
	});

	it("only counts requests accepted by the sign-in provider", async () => {
		mocks.nextAuth.mockResolvedValueOnce(new Response(null, { status: 403 }));
		const request = emailSignIn("person@example.com");
		request.headers.set("x-real-ip", "192.0.2.8");
		const response = await POST(request, context("signin", "email"));
		expect(response.status).toBe(403);
		expect(mocks.isRateLimited).not.toHaveBeenCalled();
	});

	it("stops a network-limited send and leaves the email budget untouched", async () => {
		const req = emailSignIn("person@example.com");
		req.headers.set("x-real-ip", "192.0.2.8");
		mocks.isRateLimited.mockResolvedValueOnce(true);
		const response = await POST(req, context("signin", "email"));
		expect(response.status).toBe(429);
		expect(mocks.isRateLimited).toHaveBeenCalledTimes(1);
		expect(mocks.isRateLimited).toHaveBeenCalledWith(
			"rl_auth_otp_send",
			expect.objectContaining({
				key: expect.stringMatching(/^email-code-send-network:/),
			}),
		);
		expect(mocks.nextAuth).toHaveBeenCalledOnce();
		expect(await response.json()).toEqual({
			url: `${env.WEB_URL}/api/auth/error?error=EmailRateLimited`,
		});
	});

	it("uses one bucket per normalized email", async () => {
		await POST(emailSignIn(" Person@Example.COM "), context("signin", "email"));
		await POST(emailSignIn("person@example.com"), context("signin", "email"));

		const [first, second] = mocks.isRateLimited.mock.calls.map(
			([, opts]) => (opts as { key: string }).key,
		);
		expect(second).toBe(first);
	});

	it("uses one bucket for compatibility spellings of an email", async () => {
		await POST(
			emailSignIn("person\uFF20example.com"),
			context("signin", "email"),
		);
		await POST(emailSignIn("person@example.com"), context("signin", "email"));

		const keys = mocks.isRateLimited.mock.calls.map(
			([, opts]) => (opts as { key: string }).key,
		);
		expect(keys).toHaveLength(2);
		expect(keys[1]).toBe(keys[0]);
	});

	it("keeps the 429 status and identifies a temporary limit for the sign-in form", async () => {
		mocks.isRateLimited.mockResolvedValue(true);
		const response = await POST(
			emailSignIn("person@example.com"),
			context("signin", "email"),
		);
		expect(response.status).toBe(429);
		const { url } = (await response.json()) as { url: string };
		expect(new URL(url).searchParams.get("error")).toBe("EmailRateLimited");
	});

	it("redirects non-JSON requests to the error page when limited", async () => {
		mocks.isRateLimited.mockResolvedValue(true);
		const response = await POST(
			emailSignIn("person@example.com", { json: "false" }),
			context("signin", "email"),
		);
		expect(response.status).toBe(302);
		const location = new URL(response.headers.get("location") ?? "");
		expect(location.pathname).toBe("/api/auth/error");
		expect(location.searchParams.get("error")).toBe("EmailRateLimited");
	});
});

describe("email code verification", () => {
	it("reports a temporary pause to the form without checking the code", async () => {
		const request = emailCallback({
			email: "person@example.com",
			token: "123456",
		});
		request.headers.set("accept", "application/json");
		request.headers.set("x-real-ip", "192.0.2.2");
		mocks.isRateLimited.mockResolvedValueOnce(true);
		const response = await GET(request, context("callback", "email"));
		expect(response.status).toBe(429);
		expect(await response.json()).toEqual({ error: "EmailRateLimited" });
		expect(mocks.nextAuth).not.toHaveBeenCalled();
	});

	it("passes an allowed verification to NextAuth", async () => {
		const response = await GET(
			emailCallback({ email: "person@example.com", token: "123456" }),
			context("callback", "email"),
		);

		expect(mocks.nextAuth).toHaveBeenCalledTimes(1);
		expect(await response.json()).toMatchObject({ handledBy: "next-auth" });
		expect(mocks.isRateLimited.mock.calls[0]?.[0]).toBe("rl_auth_otp_verify");
	});

	it("limits compatibility spellings of an email in the same bucket", async () => {
		await GET(
			emailCallback({ email: "person\uFF20example.com", token: "123456" }),
			context("callback", "email"),
		);
		await GET(
			emailCallback({ email: "person@example.com", token: "123456" }),
			context("callback", "email"),
		);

		const keys = mocks.isRateLimited.mock.calls.map(
			([, opts]) => (opts as { key: string }).key,
		);
		expect(keys).toHaveLength(2);
		expect(keys[1]).toBe(keys[0]);
	});

	it("verifies a compatibility spelling under the identifier the code was issued to", async () => {
		await GET(
			emailCallback({
				email: " Person@\uFF25xample.com",
				token: "123456",
				callbackUrl: "/dashboard",
			}),
			context("callback", "email"),
		);

		const forwarded = mocks.nextAuth.mock.calls[0]?.[0];
		expect(forwarded?.nextUrl.searchParams.get("email")).toBe(
			"person@example.com",
		);
		expect(forwarded?.nextUrl.searchParams.get("token")).toBe("123456");
		expect(forwarded?.nextUrl.searchParams.get("callbackUrl")).toBe(
			"/dashboard",
		);
	});

	it("forwards an already normalized verification unchanged", async () => {
		const request = emailCallback({
			email: "person@example.com",
			token: "123456",
		});

		await GET(request, context("callback", "email"));

		expect(mocks.nextAuth.mock.calls[0]?.[0]).toBe(request);
	});

	it.each(["pérson@example.com", "person@@example.com"])(
		"redirects %j to the verification error without checking the code",
		async (email) => {
			const response = await GET(
				emailCallback({ email, token: "123456" }),
				context("callback", "email"),
			);

			expect(response.status).toBe(302);
			expect(mocks.nextAuth).not.toHaveBeenCalled();
			const location = new URL(response.headers.get("location") ?? "");
			expect(location.searchParams.get("error")).toBe("Verification");
		},
	);

	it("redirects to the verification error without checking the code when limited", async () => {
		mocks.isRateLimited.mockResolvedValue(true);

		const response = await GET(
			emailCallback({ email: "person@example.com", token: "123456" }),
			context("callback", "email"),
		);

		expect(response.status).toBe(302);
		expect(mocks.nextAuth).not.toHaveBeenCalled();
		const location = new URL(response.headers.get("location") ?? "");
		expect(location.pathname).toBe("/api/auth/error");
		expect(location.searchParams.get("error")).toBe("Verification");
	});
});

describe("other auth routes", () => {
	it.each([
		["GET", ["session"]],
		["GET", ["csrf"]],
		["GET", ["providers"]],
		["POST", ["signin", "google"]],
		["GET", ["callback", "google"]],
		["GET", ["signin", "email"]],
		["POST", ["signout"]],
	] as const)("leaves %s %j untouched", async (method, segments) => {
		mocks.isRateLimited.mockResolvedValue(true);
		const request = new NextRequest(
			`${env.WEB_URL}/api/auth/${segments.join("/")}?email=person%40example.com&token=123456`,
			{
				method,
				...(method === "POST"
					? {
							headers: { "content-type": "application/x-www-form-urlencoded" },
							body: new URLSearchParams({ email: "person@example.com" }),
						}
					: {}),
			},
		);

		const handler = method === "POST" ? POST : GET;
		await handler(request, context(...segments));

		expect(mocks.isRateLimited).not.toHaveBeenCalled();
		expect(mocks.nextAuth).toHaveBeenCalledTimes(1);
	});
});
