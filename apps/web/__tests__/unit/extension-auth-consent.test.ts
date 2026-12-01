import { Database, Videos } from "@cap/web-backend";
import { ExtensionHttpLive, Extensions } from "@cap/web-backend/src/Extension";
import { Http, HttpAuthMiddleware } from "@cap/web-domain";
import { HttpApiBuilder, HttpServer } from "@effect/platform";
import { type Context, Effect, Layer } from "effect";
import { afterAll, beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	browserAccountId: "account-1",
	mintAuthKey: vi.fn<(id: string, version: number) => string>(
		() => "synthetic-key",
	),
}));

vi.mock("server-only", () => ({}));
vi.mock("@cap/env", async (importOriginal) => {
	const original = await importOriginal<typeof import("@cap/env")>();
	return {
		...original,
		serverEnv: () => ({
			WEB_URL: "https://cap.example",
			CAP_CHROME_EXTENSION_ID: "abcdefghijklmnopabcdefghijklmnop",
		}),
	};
});
vi.mock("@cap/database/auth/session", async (importOriginal) => ({
	...(await importOriginal<typeof import("@cap/database/auth/session")>()),
	getBrowserCredentialSession: async () => ({
		id: mocks.browserAccountId,
		authSessionVersion: 3,
	}),
}));
vi.mock("@cap/database/auth/auth-options", async (importOriginal) => ({
	...(await importOriginal<typeof import("@cap/database/auth/auth-options")>()),
	getServerSession: async () => ({ user: { id: "account-1" } }),
}));

const { handler, dispose } = HttpApiBuilder.api(Http.ApiContract).pipe(
	Layer.provide(ExtensionHttpLive),
	Layer.provideMerge(
		Layer.succeed(
			Database,
			Database.make({
				use: () =>
					Effect.succeed([
						{ id: "account-1", email: "user@example.com" },
					] as never),
			}),
		),
	),
	Layer.provideMerge(
		Layer.succeed(Videos, {} as Context.Tag.Service<typeof Videos>),
	),
	Layer.provideMerge(
		Layer.succeed(
			Extensions,
			Extensions.make({
				isUserPro: () => Effect.die("unused"),
				mintAuthKey: (id, version) =>
					Effect.sync(() => mocks.mintAuthKey(id, version)),
				revokeAuthKey: () => Effect.die("unused"),
				resolveBootstrapOrganization: () => Effect.die("unused"),
			}),
		),
	),
	Layer.provideMerge(Layer.succeed(HttpAuthMiddleware, Effect.die("unused"))),
	Layer.merge(HttpServer.layerContext),
	HttpApiBuilder.toWebHandler,
);

const authEndpoint = "https://cap.example/api/extension/auth";
const redirectUri = "https://abcdefghijklmnopabcdefghijklmnop.chromiumapp.org/";
const state = "extension-state";
const approve = (accountId: string | null = "account-1") => {
	const body = new URLSearchParams({ redirectUri, state });
	if (accountId !== null) body.set("accountId", accountId);
	return handler(
		new Request(`${authEndpoint}/approve`, {
			method: "POST",
			headers: { "sec-fetch-site": "same-origin" },
			body,
		}),
	);
};

beforeEach(() => {
	mocks.browserAccountId = "account-1";
	mocks.mintAuthKey.mockClear();
});
afterAll(dispose);

describe("extension browser consent", () => {
	it("renders the approval form with the shown account and denies framing", async () => {
		const response = await handler(
			new Request(
				`${authEndpoint}/start?${new URLSearchParams({ redirectUri, state })}`,
			),
		);
		const html = await response.text();

		expect(response.status).toBe(200);
		expect(response.headers.get("x-frame-options")).toBe("DENY");
		expect(response.headers.get("content-security-policy")).toContain(
			"frame-ancestors 'none'",
		);
		expect(html).toContain('name="accountId" value="account-1"');
		expect(html).toContain(
			`${redirectUri}#error=access_denied&amp;state=${state}`,
		);
	});

	it.each([
		{
			reason: "a switched browser account",
			accountId: "account-1",
			browserAccountId: "account-2",
		},
		{
			reason: "an older form without an account",
			accountId: null,
			browserAccountId: "account-1",
		},
	])("redraws consent for $reason", async ({ accountId, browserAccountId }) => {
		mocks.browserAccountId = browserAccountId;
		const response = await approve(accountId);
		const next = new URL(response.headers.get("location") ?? "");

		expect(response.status).toBe(303);
		expect(next.origin + next.pathname).toBe(`${authEndpoint}/start`);
		expect(Object.fromEntries(next.searchParams)).toEqual({
			redirectUri,
			state,
		});
		expect(mocks.mintAuthKey).not.toHaveBeenCalled();
	});

	it("returns the approved matching account to the original Chrome callback", async () => {
		const response = await approve();
		const callback = new URL(response.headers.get("location") ?? "");

		expect(response.status).toBe(302);
		expect(callback.origin + callback.pathname).toBe(redirectUri);
		expect(
			Object.fromEntries(new URLSearchParams(callback.hash.slice(1))),
		).toEqual({
			authApiKey: "synthetic-key",
			userId: "account-1",
			state,
		});
		expect(mocks.mintAuthKey).toHaveBeenCalledExactlyOnceWith("account-1", 3);
	});
});
