import {
	authOptions,
	decodeSessionToken,
} from "@cap/database/auth/auth-options";
import type {
	SsoAuthContext,
	ValidatedSsoIdentity,
} from "@cap/database/auth/sso";
import { Organisation } from "@cap/web-domain";
import type { SQL } from "drizzle-orm";
import { MySqlDialect } from "drizzle-orm/mysql-core";
import type { Account, NextAuthOptions } from "next-auth";
import type { Adapter } from "next-auth/adapters";
import type { EmailConfig } from "next-auth/providers/email";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

type AuthUser = {
	id: string;
	name: string;
	lastName: string | null;
	email: string;
	image: string | null;
	authSessionVersion: number;
};

const mocks = vi.hoisted(() => ({
	users: [] as AuthUser[],
	oidcAccounts: [] as { userId: string; providerAccountId: string }[],
	where: vi.fn(),
	select: vi.fn(),
	validate: vi.fn<(...args: unknown[]) => Promise<ValidatedSsoIdentity>>(),
	provision: vi.fn<(...args: unknown[]) => Promise<void>>(),
	adapter: vi.fn<
		(
			client: unknown,
			options: {
				getSsoIdentity: () => ValidatedSsoIdentity | null;
				isOidcLinkRestrictedToNewUser?: () => boolean;
			},
		) => Adapter
	>(() => ({})),
	isCap: undefined as string | undefined,
	disposableSignup: vi.fn<(email: string) => Promise<boolean>>(
		async () => false,
	),
	recordProvenEmail: vi.fn<(...args: unknown[]) => Promise<boolean>>(
		async () => true,
	),
}));

const env = vi.hoisted(() => ({
	APPLE_CLIENT_ID: "so.cap.auth",
	APPLE_CLIENT_SECRET: "apple-secret",
	CAP_ALLOWED_SIGNUP_DOMAINS: undefined as string | undefined,
	CAP_BLOCKED_SIGNUP_DOMAINS: undefined as string | undefined,
	GOOGLE_CLIENT_ID: "google-client",
	GOOGLE_CLIENT_SECRET: "google-secret",
	NEXTAUTH_SECRET: "next-auth-secret",
	OIDC_ISSUER: undefined as string | undefined,
	OIDC_CLIENT_ID: undefined as string | undefined,
	OIDC_CLIENT_SECRET: undefined as string | undefined,
	OIDC_ALLOW_UNKNOWN_EMAIL_VERIFICATION: false,
	RESEND_API_KEY: undefined,
	WORKOS_API_KEY: "workos-secret",
	WORKOS_CLIENT_ID: "workos-client",
	TRUSTED_PROXY_AUTH_HEADER: undefined as string | undefined,
	TRUSTED_PROXY_AUTH_EMAIL: undefined as string | undefined,
	TRUSTED_PROXY_AUTH_SECRET: undefined as string | undefined,
}));

vi.mock("@cap/env", () => ({
	serverEnv: () => env,
	buildEnv: {
		get NEXT_PUBLIC_IS_CAP() {
			return mocks.isCap;
		},
	},
}));

vi.mock("@cap/database", () => ({
	db: () => ({ select: mocks.select }),
}));

vi.mock("@cap/database/auth/sso", () => ({
	validateSsoSignIn: mocks.validate,
	provisionSsoMembership: mocks.provision,
}));

vi.mock("../../../../packages/database/auth/drizzle-adapter", () => ({
	DrizzleAdapter: mocks.adapter,
}));

vi.mock("../../../../packages/database/auth/disposable-signup", () => ({
	isDisposableEmailSignup: mocks.disposableSignup,
}));

vi.mock("../../../../packages/database/auth/proven-email", () => ({
	recordProvenEmail: mocks.recordProvenEmail,
}));

const WORKOS_ACCOUNT: Account = {
	provider: "workos",
	providerAccountId: "prof_01A",
	type: "oauth",
};
const PROFILE = {
	id: "prof_01A",
	organization_id: "org_01A",
	connection_id: "conn_01A",
	email: "alex@company.example",
};
const IDENTITY: ValidatedSsoIdentity = {
	organizationId: Organisation.OrganisationId.make("cap-org"),
	workosOrganizationId: PROFILE.organization_id,
	connectionId: PROFILE.connection_id,
	profileId: PROFILE.id,
	email: PROFILE.email,
};
const CONTEXT: SsoAuthContext = {
	actorId: null,
	intent: {
		version: 1,
		organizationId: IDENTITY.organizationId,
		workosOrganizationId: IDENTITY.workosOrganizationId,
		connectionId: IDENTITY.connectionId,
		actorId: null,
		issuedAt: 1,
		nonce: "a".repeat(32),
	},
};
const AUTHENTICATED_USER = { id: "authenticated-user", email: PROFILE.email };

function callbacksFor(options: NextAuthOptions) {
	const signIn = options.callbacks?.signIn;
	const jwt = options.callbacks?.jwt;
	if (!signIn || !jwt) throw new Error("Auth callbacks are missing");
	return { signIn, jwt };
}

// next-auth keeps a Credentials provider's custom id in `options` until it
// merges providers at runtime, so read it from there when present.
function providerIds(options: NextAuthOptions) {
	return options.providers.map(
		(provider) =>
			(provider.options as { id?: string } | undefined)?.id ?? provider.id,
	);
}

describe("authOptions", () => {
	beforeEach(() => {
		mocks.isCap = undefined;
		env.APPLE_CLIENT_ID = "so.cap.auth";
		env.APPLE_CLIENT_SECRET = "apple-secret";
		env.WORKOS_CLIENT_ID = "workos-client";
		env.WORKOS_API_KEY = "workos-secret";
		env.OIDC_ISSUER = undefined;
		env.OIDC_CLIENT_ID = undefined;
		env.OIDC_CLIENT_SECRET = undefined;
		env.OIDC_ALLOW_UNKNOWN_EMAIL_VERIFICATION = false;
		env.CAP_ALLOWED_SIGNUP_DOMAINS = undefined;
		env.CAP_BLOCKED_SIGNUP_DOMAINS = undefined;
		env.TRUSTED_PROXY_AUTH_HEADER = undefined;
		env.TRUSTED_PROXY_AUTH_EMAIL = undefined;
		env.TRUSTED_PROXY_AUTH_SECRET = undefined;
		mocks.validate.mockReset().mockResolvedValue(IDENTITY);
		mocks.provision.mockReset().mockResolvedValue(undefined);
		mocks.adapter.mockClear();
		mocks.users = [
			{
				...AUTHENTICATED_USER,
				name: "Alex",
				lastName: null,
				image: null,
				authSessionVersion: 4,
			},
		];
		mocks.oidcAccounts = [];
		mocks.select.mockReset().mockImplementation(() => ({
			from: () => ({ where: mocks.where }),
		}));
		mocks.where.mockReset().mockImplementation((condition: SQL) => ({
			limit: async () => {
				const query = new MySqlDialect().sqlToQuery(condition);
				const accountMatch =
					/^\(`accounts`\.`provider` = \? and `accounts`\.`providerAccountId` = \?\)$/.exec(
						query.sql,
					);
				if (accountMatch) {
					const [provider, providerAccountId] = query.params;
					if (provider !== "oidc") {
						throw new Error(`Unexpected account provider ${provider}`);
					}
					return mocks.oidcAccounts.filter(
						(account) => account.providerAccountId === providerAccountId,
					);
				}
				const match = /^`users`\.`(id|email)` = \?$/.exec(query.sql);
				if (!match?.[1]) {
					throw new Error(`Unexpected auth predicate ${query.sql}`);
				}
				const column = match[1] as "id" | "email";
				return mocks.users.filter((user) => user[column] === query.params[0]);
			},
		}));
	});

	afterEach(() => vi.unstubAllEnvs());

	it.each([undefined, "", "false", "true"])(
		"only logs undelivered codes for self-hosts (NEXT_PUBLIC_IS_CAP: %j)",
		async (isCap) => {
			mocks.isCap = isCap;
			vi.stubEnv("NODE_ENV", "production");
			const log = vi.spyOn(console, "log").mockImplementation(() => {});
			const provider = authOptions().providers.find(
				(provider) => provider.id === "email",
			) as EmailConfig;
			const options = provider.options as EmailConfig;
			const result = options.sendVerificationRequest({
				identifier: "person@example.com",
				token: "123456",
				url: "http://localhost/verify",
				expires: new Date(),
				provider,
				theme: {},
			});
			if (isCap === "true") {
				await expect(result).rejects.toThrow("RESEND_API_KEY");
				expect(log).not.toHaveBeenCalled();
			} else {
				await result;
				expect(log).toHaveBeenCalledWith("🔢 Code: 123456");
			}
		},
	);

	it("enables Apple when both OAuth credentials are configured", () => {
		const options = authOptions();
		const providers = options.providers.map((provider) => provider.id);

		expect(providers).toContain("apple");
		expect(options.cookies?.callbackUrl?.options.sameSite).toBe("none");
		expect(options.cookies?.pkceCodeVerifier?.options.sameSite).toBe("none");
	});

	it("does not expose a partially configured Apple provider", () => {
		env.APPLE_CLIENT_SECRET = "";

		const providers = authOptions().providers.map((provider) => provider.id);

		expect(providers).not.toContain("apple");
	});

	it.each(["WORKOS_CLIENT_ID", "WORKOS_API_KEY"] as const)(
		"does not offer SSO when %s is missing",
		(key) => {
			env[key] = "";

			expect(
				authOptions().providers.map((provider) => provider.id),
			).not.toContain("workos");
		},
	);

	it("enables trusted-proxy sign-in when header, email and secret are configured", () => {
		env.TRUSTED_PROXY_AUTH_HEADER = "x-openhost-is-owner";
		env.TRUSTED_PROXY_AUTH_EMAIL = PROFILE.email;
		env.TRUSTED_PROXY_AUTH_SECRET = "proxy-secret";

		expect(providerIds(authOptions())).toContain("trusted-proxy");
	});

	it("does not expose trusted-proxy sign-in by default", () => {
		expect(providerIds(authOptions())).not.toContain("trusted-proxy");
	});

	it.each([
		"TRUSTED_PROXY_AUTH_HEADER",
		"TRUSTED_PROXY_AUTH_EMAIL",
		"TRUSTED_PROXY_AUTH_SECRET",
	] as const)(
		"does not expose a partially configured trusted-proxy provider when %s is missing",
		(key) => {
			env.TRUSTED_PROXY_AUTH_HEADER = "x-openhost-is-owner";
			env.TRUSTED_PROXY_AUTH_EMAIL = PROFILE.email;
			env.TRUSTED_PROXY_AUTH_SECRET = "proxy-secret";
			env[key] = undefined;

			expect(providerIds(authOptions())).not.toContain("trusted-proxy");
		},
	);

	it.each([undefined, "", "   "])(
		"does not register trusted-proxy with only header/email and an unusable secret (%s)",
		(secret) => {
			env.TRUSTED_PROXY_AUTH_HEADER = "x-openhost-is-owner";
			env.TRUSTED_PROXY_AUTH_EMAIL = PROFILE.email;
			env.TRUSTED_PROXY_AUTH_SECRET = secret;

			expect(providerIds(authOptions())).not.toContain("trusted-proxy");
		},
	);

	describe("generic OIDC email verification", () => {
		const account: Account = {
			provider: "oidc",
			providerAccountId: "oidc-user",
			type: "oauth",
		};
		type OidcProfile = { email?: string; email_verified?: unknown };
		const userForProfile = (profile: OidcProfile) => ({
			id: account.providerAccountId,
			email: profile.email ?? null,
		});
		const signInWithProfile = (
			profile: OidcProfile,
			options = authOptions(),
		) => {
			const { signIn } = callbacksFor(options);
			return signIn({ user: userForProfile(profile), account, profile });
		};

		beforeEach(() => {
			env.OIDC_ISSUER = "https://idp.example";
			env.OIDC_CLIENT_ID = "oidc-client";
			env.OIDC_CLIENT_SECRET = "oidc-secret";
		});

		it.each([undefined, "proxy-secret"])(
			"preserves independent OIDC sign-in with proxy secret %s",
			async (secret) => {
				env.TRUSTED_PROXY_AUTH_HEADER = "x-openhost-is-owner";
				env.TRUSTED_PROXY_AUTH_EMAIL = PROFILE.email;
				env.TRUSTED_PROXY_AUTH_SECRET = secret;
				const options = authOptions();
				expect(providerIds(options)).toContain("oidc");
				expect(providerIds(options).includes("trusted-proxy")).toBe(!!secret);
				const { signIn } = callbacksFor(options);
				const profile = { email: PROFILE.email, email_verified: true };

				await expect(
					signIn({ user: userForProfile(profile), account, profile }),
				).resolves.toBe(true);
			},
		);

		it.each([
			[true, true],
			["true", true],
			[false, "/login?error=OidcEmailUnverified"],
			["false", "/login?error=OidcEmailUnverified"],
			[undefined, "/login?error=OidcEmailUnverified"],
		])("handles email_verified %j", async (emailVerified, expected) => {
			await expect(
				signInWithProfile({
					email: "new@company.example",
					email_verified: emailVerified,
				}),
			).resolves.toBe(expected);
		});

		it("rejects a missing email claim", async () => {
			env.OIDC_ALLOW_UNKNOWN_EMAIL_VERIFICATION = true;

			await expect(signInWithProfile({ email_verified: true })).resolves.toBe(
				"/login?error=OidcEmailUnverified",
			);
		});

		describe("with unknown email verification allowed", () => {
			beforeEach(() => {
				env.OIDC_ALLOW_UNKNOWN_EMAIL_VERIFICATION = true;
			});

			it.each([false, "false"])(
				"always rejects explicit email_verified %j",
				async (emailVerified) => {
					mocks.select.mockClear();

					await expect(
						signInWithProfile({
							email: "new@company.example",
							email_verified: emailVerified,
						}),
					).resolves.toBe("/login?error=OidcEmailUnverified");
					expect(mocks.select).not.toHaveBeenCalled();
				},
			);

			it.each([undefined, null])(
				"accepts missing email_verified (%j) for a new user",
				async (emailVerified) => {
					await expect(
						signInWithProfile({
							email: "new@company.example",
							email_verified: emailVerified,
						}),
					).resolves.toBe(true);
				},
			);

			it("enables the adapter's new-user linking restriction after accepting missing verification", async () => {
				const options = authOptions();
				void options.adapter;
				const adapterOptions = mocks.adapter.mock.calls.at(-1)?.[1];
				if (!adapterOptions?.isOidcLinkRestrictedToNewUser)
					throw new Error("Missing OIDC link restriction");
				expect(adapterOptions.isOidcLinkRestrictedToNewUser()).toBe(false);
				await expect(
					signInWithProfile({ email: "new@company.example" }, options),
				).resolves.toBe(true);

				expect(adapterOptions.isOidcLinkRestrictedToNewUser()).toBe(true);
			});

			it("leaves the adapter linking restriction off for a verified email", async () => {
				const options = authOptions();
				void options.adapter;
				const adapterOptions = mocks.adapter.mock.calls.at(-1)?.[1];
				if (!adapterOptions?.isOidcLinkRestrictedToNewUser)
					throw new Error("Missing OIDC link restriction");
				await expect(
					signInWithProfile(
						{
							email: "new@company.example",
							email_verified: "true",
						},
						options,
					),
				).resolves.toBe(true);

				expect(adapterOptions.isOidcLinkRestrictedToNewUser()).toBe(false);
			});

			it.each([undefined, null])(
				"does not auto-link missing email_verified (%j) to an existing unlinked user",
				async (emailVerified) => {
					await expect(
						signInWithProfile({
							email: PROFILE.email,
							email_verified: emailVerified,
						}),
					).resolves.toBe("/login?error=OAuthAccountNotLinked");
				},
			);

			it("does not auto-link missing verification through a unicode stored email alias", async () => {
				mocks.users.push({
					id: "unicode-user",
					email: "person@exámple.com",
					name: "Person",
					lastName: null,
					image: null,
					authSessionVersion: 1,
				});

				await expect(
					signInWithProfile({
						email: "person@xn--exmple-qta.com",
						email_verified: undefined,
					}),
				).resolves.toBe("/login?error=OAuthAccountNotLinked");
			});

			it.each([undefined, null])(
				"accepts missing email_verified (%j) for an already-linked OIDC account",
				async (emailVerified) => {
					mocks.oidcAccounts = [
						{
							userId: AUTHENTICATED_USER.id,
							providerAccountId: account.providerAccountId,
						},
					];

					await expect(
						signInWithProfile({
							email: PROFILE.email,
							email_verified: emailVerified,
						}),
					).resolves.toBe(true);
				},
			);

			it.each(["yes", 1])(
				"rejects malformed email_verified %j",
				async (emailVerified) => {
					await expect(
						signInWithProfile({
							email: "new@company.example",
							email_verified: emailVerified,
						}),
					).resolves.toBe("/login?error=OidcEmailUnverified");
				},
			);
		});
	});

	describe("trusted-proxy authorize", () => {
		type Authorize = (
			credentials: Record<string, string> | undefined,
			req: { headers?: Record<string, string> },
		) => Promise<unknown>;

		function trustedProxyAuthorize() {
			const options = authOptions();
			const provider = options.providers[
				providerIds(options).indexOf("trusted-proxy")
			] as { options?: { authorize?: Authorize } } | undefined;
			const authorize = provider?.options?.authorize;
			if (!authorize) throw new Error("trusted-proxy provider is missing");
			return authorize;
		}

		beforeEach(() => {
			env.TRUSTED_PROXY_AUTH_HEADER = "X-OpenHost-Is-Owner";
			env.TRUSTED_PROXY_AUTH_EMAIL = "Alex@Company.example";
			env.TRUSTED_PROXY_AUTH_SECRET = "proxy-secret";
		});

		const validHeaders = {
			"x-openhost-is-owner": "true",
			"x-trusted-proxy-secret": "proxy-secret",
		};

		it("signs in the configured user when the proxy sets both headers", async () => {
			await expect(
				trustedProxyAuthorize()({}, { headers: validHeaders }),
			).resolves.toMatchObject({
				id: AUTHENTICATED_USER.id,
				email: AUTHENTICATED_USER.email,
			});
		});

		it.each([
			["header is absent", { "x-trusted-proxy-secret": "proxy-secret" }],
			[
				"header is not exactly 'true'",
				{ ...validHeaders, "x-openhost-is-owner": "1" },
			],
		])("fails closed when the %s", async (_label, headers) => {
			await expect(
				trustedProxyAuthorize()({}, { headers }),
			).resolves.toBeNull();
			expect(mocks.select).not.toHaveBeenCalled();
		});

		it("fails closed when the configured user does not exist", async () => {
			env.TRUSTED_PROXY_AUTH_EMAIL = "nobody@company.example";

			await expect(
				trustedProxyAuthorize()({}, { headers: validHeaders }),
			).resolves.toBeNull();
			expect(mocks.select).toHaveBeenCalledOnce();
		});

		it.each([undefined, "", "   "])(
			"fails closed if the configured secret becomes unusable after registration (%s)",
			async (secret) => {
				const authorize = trustedProxyAuthorize();
				env.TRUSTED_PROXY_AUTH_SECRET = secret;
				await expect(
					authorize({}, { headers: validHeaders }),
				).resolves.toBeNull();
				expect(mocks.select).not.toHaveBeenCalled();
			},
		);

		it.each([undefined, "", "wrong", "x".repeat(1024), ["proxy-secret"]])(
			"rejects missing, empty, incorrect or malformed request secrets (%s)",
			async (secret) => {
				await expect(
					trustedProxyAuthorize()(
						{},
						{
							headers: {
								...validHeaders,
								"x-trusted-proxy-secret": secret,
							} as Record<string, string>,
						},
					),
				).resolves.toBeNull();
				expect(mocks.select).not.toHaveBeenCalled();
			},
		);

		it("rejects requests without headers", async () => {
			await expect(trustedProxyAuthorize()({}, {})).resolves.toBeNull();
			expect(mocks.select).not.toHaveBeenCalled();
		});

		it("always requires the shared secret", async () => {
			const authorize = trustedProxyAuthorize();

			await expect(
				authorize({}, { headers: { "x-openhost-is-owner": "true" } }),
			).resolves.toBeNull();
			await expect(
				authorize(
					{},
					{
						headers: {
							"x-openhost-is-owner": "true",
							"x-trusted-proxy-secret": "wrong",
						},
					},
				),
			).resolves.toBeNull();
			await expect(
				authorize(
					{},
					{
						headers: {
							"x-openhost-is-owner": "true",
							"x-trusted-proxy-secret": "proxy-secret",
						},
					},
				),
			).resolves.toMatchObject({ id: AUTHENTICATED_USER.id });
		});
	});

	// authOptions() is rebuilt on every session lookup, so a per-instance
	// warning would log on every authenticated request.
	it("warns about trusted-proxy sign-in once per process", async () => {
		vi.resetModules();
		const { authOptions: freshAuthOptions } = await import(
			"@cap/database/auth/auth-options"
		);
		env.TRUSTED_PROXY_AUTH_HEADER = "x-openhost-is-owner";
		env.TRUSTED_PROXY_AUTH_EMAIL = PROFILE.email;
		const warn = vi.spyOn(console, "warn").mockImplementation(() => {});

		try {
			void freshAuthOptions().providers;
			expect(warn).not.toHaveBeenCalled();
			env.TRUSTED_PROXY_AUTH_SECRET = "proxy-secret";
			for (let i = 0; i < 3; i++) void freshAuthOptions().providers;

			expect(
				warn.mock.calls.filter(([message]) =>
					String(message).includes("trusted-proxy sign-in is ENABLED"),
				),
			).toHaveLength(1);
		} finally {
			warn.mockRestore();
		}
	});

	// Without an explicit maxAge next-auth falls back to 24 hours, which is far
	// too long for a 6-digit code and contradicts what the OTP email tells users.
	it("expires email verification codes after the advertised 10 minutes", () => {
		const email = authOptions().providers.find(
			(provider) => provider.id === "email",
		);

		expect(email).toBeDefined();
		expect((email as { options?: { maxAge?: number } }).options?.maxAge).toBe(
			10 * 60,
		);
	});

	it("only charges accepted code requests, once and separately from verification", async () => {
		const onEmailVerificationRequest = vi.fn(
			async () => "/login?error=EmailRateLimited",
		);
		const { signIn } = callbacksFor(
			authOptions(undefined, { onEmailVerificationRequest }),
		);
		const user = { id: "person", email: "Person@example.com" };
		const account: Account = {
			provider: "email",
			providerAccountId: user.email,
			type: "email",
		};
		env.CAP_BLOCKED_SIGNUP_DOMAINS = "example.com";
		await expect(
			signIn({ user, account, email: { verificationRequest: true } }),
		).resolves.toBe("/login?error=SignupBlocked");
		expect(onEmailVerificationRequest).not.toHaveBeenCalled();
		env.CAP_BLOCKED_SIGNUP_DOMAINS = undefined;
		await expect(
			signIn({ user, account, email: { verificationRequest: true } }),
		).resolves.toBe("/login?error=EmailRateLimited");
		await expect(signIn({ user, account })).resolves.toBe(true);
		expect(onEmailVerificationRequest).toHaveBeenCalledExactlyOnceWith(
			"person@example.com",
		);
	});

	it("sends blocked domains and addresses to the login page with SignupBlocked", async () => {
		env.CAP_BLOCKED_SIGNUP_DOMAINS = "blocked.example, someone@other.example";
		const callbacks = callbacksFor(authOptions(CONTEXT));

		await expect(
			callbacks.signIn({
				user: { id: "u1", email: "Anyone@Blocked.example" },
				account: { provider: "google", providerAccountId: "g1", type: "oauth" },
			}),
		).resolves.toBe("/login?error=SignupBlocked");
		await expect(
			callbacks.signIn({
				user: { id: "u2", email: "someone@other.example" },
				account: {
					provider: "email",
					providerAccountId: "someone@other.example",
					type: "email",
				},
				email: { verificationRequest: true },
			}),
		).resolves.toBe("/login?error=SignupBlocked");
		await expect(
			callbacks.signIn({
				user: { id: "u3", email: "else@other.example" },
				account: { provider: "google", providerAccountId: "g3", type: "oauth" },
			}),
		).resolves.toBe(true);
	});

	it("expires existing sessions whose email is blocked", async () => {
		const { encode } = await import("next-auth/jwt");
		const secret = "next-auth-secret";
		const token = await encode({
			token: {
				id: "user-1",
				email: "someone@blocked.example",
				sessionVersion: 0,
			},
			secret,
		});
		env.CAP_BLOCKED_SIGNUP_DOMAINS = "blocked.example";
		await expect(decodeSessionToken({ token, secret })).resolves.toBeNull();
		env.CAP_BLOCKED_SIGNUP_DOMAINS = undefined;
		mocks.select.mockReturnValueOnce({
			from: () => ({
				where: () => ({ limit: async () => [{ authSessionVersion: 0 }] }),
			}),
		} as never);
		await expect(decodeSessionToken({ token, secret })).resolves.toMatchObject({
			id: "user-1",
			email: "someone@blocked.example",
		});
	});

	it("expires existing sessions once the account's current email is blocked", async () => {
		const { encode } = await import("next-auth/jwt");
		const secret = "next-auth-secret";
		const token = await encode({
			token: { id: "user-1", email: "before@open.example", sessionVersion: 0 },
			secret,
		});
		const stored = (email: string) =>
			mocks.select.mockReturnValueOnce({
				from: () => ({
					where: () => ({
						limit: async () => [{ authSessionVersion: 0, email }],
					}),
				}),
			} as never);
		env.CAP_BLOCKED_SIGNUP_DOMAINS = "blocked.example";

		stored("before@open.example");
		await expect(decodeSessionToken({ token, secret })).resolves.toMatchObject({
			id: "user-1",
		});
		stored("after@blocked.example");
		await expect(decodeSessionToken({ token, secret })).resolves.toBeNull();
		env.CAP_BLOCKED_SIGNUP_DOMAINS = undefined;
	});

	it("sends new accounts on disposable addresses to the login page with DisposableEmail", async () => {
		mocks.disposableSignup.mockImplementation(
			async (email) => email === "new@throwaway.example",
		);
		const callbacks = callbacksFor(authOptions(CONTEXT));

		await expect(
			callbacks.signIn({
				user: { id: "new@throwaway.example", email: "New@Throwaway.example" },
				account: {
					provider: "email",
					providerAccountId: "new@throwaway.example",
					type: "email",
				},
				email: { verificationRequest: true },
			}),
		).resolves.toBe("/login?error=DisposableEmail");
		await expect(
			callbacks.signIn({
				user: { id: "u1", email: "new@throwaway.example" },
				account: { provider: "google", providerAccountId: "g1", type: "oauth" },
			}),
		).resolves.toBe("/login?error=DisposableEmail");
		await expect(
			callbacks.signIn({
				user: { id: "u2", email: "person@company.example" },
				account: { provider: "google", providerAccountId: "g2", type: "oauth" },
			}),
		).resolves.toBe(true);
		mocks.disposableSignup.mockReset();
		mocks.disposableSignup.mockResolvedValue(false);
	});

	it("does not run the disposable check for SSO sign-ins", async () => {
		mocks.disposableSignup.mockClear();
		mocks.validate.mockResolvedValueOnce(IDENTITY);
		const callbacks = callbacksFor(authOptions(CONTEXT));
		await callbacks.signIn({
			user: AUTHENTICATED_USER,
			account: WORKOS_ACCOUNT,
			profile: PROFILE as never,
		});
		expect(mocks.disposableSignup).not.toHaveBeenCalled();
	});

	it("does not block anyone when CAP_BLOCKED_SIGNUP_DOMAINS is unset", async () => {
		const callbacks = callbacksFor(authOptions(CONTEXT));
		await expect(
			callbacks.signIn({
				user: { id: "u1", email: "anyone@blocked.example" },
				account: { provider: "google", providerAccountId: "g1", type: "oauth" },
			}),
		).resolves.toBe(true);
	});

	it("validates the raw WorkOS profile before exposing it to the adapter", async () => {
		const options = authOptions(CONTEXT);
		const adapter = options.adapter;
		const adapterOptions = mocks.adapter.mock.lastCall?.[1];
		const callbacks = callbacksFor(options);
		expect(adapter).toBeDefined();
		expect(adapterOptions?.getSsoIdentity()).toBeNull();

		await expect(
			callbacks.signIn({
				user: AUTHENTICATED_USER,
				account: WORKOS_ACCOUNT,
				profile: PROFILE,
			}),
		).resolves.toBe(true);

		expect(mocks.validate).toHaveBeenCalledWith(
			PROFILE,
			WORKOS_ACCOUNT.providerAccountId,
			CONTEXT,
		);
		expect(adapterOptions?.getSsoIdentity()).toEqual(IDENTITY);
		expect(mocks.provision).not.toHaveBeenCalled();
	});

	it("rejects failed validation without retaining an adapter identity", async () => {
		const options = authOptions(CONTEXT);
		const callbacks = callbacksFor(options);
		const adapter = options.adapter;
		const adapterOptions = mocks.adapter.mock.lastCall?.[1];
		expect(adapter).toBeDefined();
		await callbacks.signIn({
			user: AUTHENTICATED_USER,
			account: WORKOS_ACCOUNT,
			profile: PROFILE,
		});
		mocks.validate.mockRejectedValueOnce(new Error("Connection unavailable"));

		await expect(
			callbacks.signIn({
				user: AUTHENTICATED_USER,
				account: WORKOS_ACCOUNT,
				profile: PROFILE,
			}),
		).resolves.toBe("/login?error=SsoSignInFailed");

		expect(adapterOptions?.getSsoIdentity()).toBeNull();
		expect(mocks.provision).not.toHaveBeenCalled();
	});

	it("does not provision membership without a successful signIn callback", async () => {
		const callbacks = callbacksFor(authOptions(CONTEXT));

		await expect(
			callbacks.jwt({
				token: { id: "old-user", email: PROFILE.email },
				user: AUTHENTICATED_USER,
				account: WORKOS_ACCOUNT,
			}),
		).rejects.toThrow("not verified");

		expect(mocks.provision).not.toHaveBeenCalled();
		expect(mocks.select).not.toHaveBeenCalled();
	});

	it("preserves the signed mobile continuation when SSO validation fails", async () => {
		if (!CONTEXT.intent) throw new Error("Missing fixture intent");
		const returnTo = "/api/mobile/session/request?redirectUri=cap%3A%2F%2Fauth";
		const callbacks = callbacksFor(
			authOptions({
				...CONTEXT,
				intent: { ...CONTEXT.intent, returnTo },
			}),
		);
		mocks.validate.mockRejectedValueOnce(new Error("SSO was canceled"));

		const result = await callbacks.signIn({
			user: AUTHENTICATED_USER,
			account: WORKOS_ACCOUNT,
			profile: PROFILE,
		});

		if (typeof result !== "string") throw new Error("Missing error redirect");
		const redirect = new URL(result, "https://cap.example");
		expect(redirect.pathname).toBe("/login");
		expect(redirect.searchParams.get("error")).toBe("SsoSignInFailed");
		expect(redirect.searchParams.get("next")).toBe(returnTo);
		expect(mocks.provision).not.toHaveBeenCalled();
	});

	it("does not share validation between separate authOptions instances", async () => {
		const first = callbacksFor(authOptions(CONTEXT));
		const second = callbacksFor(authOptions(CONTEXT));
		await first.signIn({
			user: AUTHENTICATED_USER,
			account: WORKOS_ACCOUNT,
			profile: PROFILE,
		});

		await expect(
			second.jwt({
				token: { id: "old-user", email: PROFILE.email },
				user: AUTHENTICATED_USER,
				account: WORKOS_ACCOUNT,
			}),
		).rejects.toThrow("not verified");
		expect(mocks.provision).not.toHaveBeenCalled();
	});

	it("awaits membership provisioning before resolving a session token", async () => {
		const callbacks = callbacksFor(authOptions(CONTEXT));
		await callbacks.signIn({
			user: AUTHENTICATED_USER,
			account: WORKOS_ACCOUNT,
			profile: PROFILE,
		});
		let release: (() => void) | undefined;
		mocks.provision.mockImplementationOnce(
			() =>
				new Promise<void>((resolve) => {
					release = resolve;
				}),
		);

		const pending = callbacks.jwt({
			token: { id: "old-user", email: PROFILE.email },
			user: AUTHENTICATED_USER,
			account: WORKOS_ACCOUNT,
		});
		expect(mocks.provision).toHaveBeenCalledWith(
			AUTHENTICATED_USER.id,
			IDENTITY,
		);
		expect(mocks.select).not.toHaveBeenCalled();
		if (!release) throw new Error("Provisioning was not started");
		release();
		await expect(pending).resolves.toMatchObject({ id: AUTHENTICATED_USER.id });
	});

	it("does not resolve a token when membership provisioning fails", async () => {
		const callbacks = callbacksFor(authOptions(CONTEXT));
		await callbacks.signIn({
			user: AUTHENTICATED_USER,
			account: WORKOS_ACCOUNT,
			profile: PROFILE,
		});
		mocks.provision.mockRejectedValueOnce(new Error("SSO billing revoked"));

		await expect(
			callbacks.jwt({
				token: { id: "old-user", email: PROFILE.email },
				user: AUTHENTICATED_USER,
				account: WORKOS_ACCOUNT,
			}),
		).rejects.toThrow("SSO billing revoked");
		expect(mocks.select).not.toHaveBeenCalled();
	});

	it("stamps the sign-in time only when someone signs in", async () => {
		const options = authOptions(CONTEXT);
		const callbacks = callbacksFor(options);
		const account = { ...WORKOS_ACCOUNT, provider: "google" };
		await callbacks.signIn({
			user: AUTHENTICATED_USER,
			account,
			profile: PROFILE,
		});
		const before = Math.floor(Date.now() / 1000);
		const signedIn = await callbacks.jwt({
			token: { id: "old-user", email: PROFILE.email },
			user: AUTHENTICATED_USER,
			account,
		});
		const after = Math.floor(Date.now() / 1000);
		expect(signedIn.authTime).toBeGreaterThanOrEqual(before);
		expect(signedIn.authTime).toBeLessThanOrEqual(after);
		expect(signedIn.authMethod).toBe("google");

		const refreshed = await callbacks.jwt({ token: { ...signedIn } } as never);
		expect(refreshed.authTime).toBe(signedIn.authTime);
		expect(refreshed.authMethod).toBe("google");

		const updated = await callbacks.jwt({
			token: { ...signedIn },
			trigger: "update",
			session: { authTime: after + 100_000, authMethod: "email" },
		} as never);
		expect(updated.authTime).toBe(signedIn.authTime);
		expect(updated.authMethod).toBe("google");

		const legacy = await callbacks.jwt({
			token: { email: AUTHENTICATED_USER.email },
		} as never);
		expect(legacy.authTime).toBeUndefined();

		const session = await options.callbacks?.session?.({
			session: { user: {}, expires: "" },
			token: { id: AUTHENTICATED_USER.id, authTime: 1234, authMethod: "email" },
		} as never);
		expect((session as { authTime?: number }).authTime).toBe(1234);
		expect((session as { authMethod?: string }).authMethod).toBe("email");
	});

	it.each(["workos", "google", "apple"])(
		"anchors %s tokens to the authenticated user ID instead of token email",
		async (provider) => {
			const callbacks = callbacksFor(authOptions(CONTEXT));
			const account = { ...WORKOS_ACCOUNT, provider };
			mocks.users.push({
				id: "wrong-email-user",
				email: "stale@other.example",
				name: "Wrong identity",
				lastName: null,
				image: null,
				authSessionVersion: 9,
			});
			await callbacks.signIn({
				user: AUTHENTICATED_USER,
				account,
				profile: PROFILE,
			});

			const token = await callbacks.jwt({
				token: {
					id: "old-user",
					email: "stale@other.example",
					sub: "provider-sub",
				},
				user: AUTHENTICATED_USER,
				account,
			});

			expect(token).toMatchObject({
				id: AUTHENTICATED_USER.id,
				email: AUTHENTICATED_USER.email,
				name: "Alex",
				sessionVersion: 4,
			});
			expect(token.sub).toBeUndefined();
			if (provider !== "workos") {
				expect(mocks.validate).not.toHaveBeenCalled();
				expect(mocks.provision).not.toHaveBeenCalled();
			}
		},
	);
});

describe("proven email on sign-in", () => {
	const signInEvent = (options: NextAuthOptions) => {
		const event = options.events?.signIn;
		if (!event) throw new Error("The signIn event is missing");
		return event;
	};

	beforeEach(() => {
		mocks.recordProvenEmail.mockReset();
		mocks.recordProvenEmail.mockResolvedValue(true);
		mocks.validate.mockReset();
	});

	it("hands the provider, its profile and its ID token to the recorder", async () => {
		const profile = { id: "google-sub", email: "alex@company.example" };
		await signInEvent(authOptions())({
			user: AUTHENTICATED_USER,
			account: {
				...WORKOS_ACCOUNT,
				provider: "google",
				id_token: "header.claims.signature",
			},
			profile,
			isNewUser: false,
		} as never);
		expect(mocks.recordProvenEmail).toHaveBeenCalledWith("authenticated-user", {
			provider: "google",
			profile,
			idToken: "header.claims.signature",
			oneTapEmail: undefined,
			ssoEmail: null,
		});
	});

	it("passes the One Tap token email from the authorized user", async () => {
		await signInEvent(authOptions())({
			user: { ...AUTHENTICATED_USER, provenEmail: "alex@company.example" },
			account: {
				provider: "google-one-tap",
				providerAccountId: "authenticated-user",
				type: "credentials",
			},
			isNewUser: false,
		} as never);
		expect(mocks.recordProvenEmail).toHaveBeenCalledWith(
			"authenticated-user",
			expect.objectContaining({
				provider: "google-one-tap",
				oneTapEmail: "alex@company.example",
			}),
		);
	});

	it("uses the validated SSO identity, not the raw profile", async () => {
		mocks.validate.mockResolvedValue(IDENTITY);
		const options = authOptions(CONTEXT);
		await callbacksFor(options).signIn({
			user: AUTHENTICATED_USER,
			account: WORKOS_ACCOUNT,
			profile: PROFILE,
		});
		await signInEvent(options)({
			user: AUTHENTICATED_USER,
			account: WORKOS_ACCOUNT,
			profile: { ...PROFILE, email: "someone@elsewhere.example" },
			isNewUser: false,
		} as never);
		expect(mocks.recordProvenEmail).toHaveBeenCalledWith(
			"authenticated-user",
			expect.objectContaining({
				provider: "workos",
				ssoEmail: IDENTITY.email,
			}),
		);
	});

	it("never fails a sign-in when recording fails", async () => {
		mocks.recordProvenEmail.mockRejectedValue(new Error("db down"));
		const error = vi.spyOn(console, "error").mockImplementation(() => {});
		await expect(
			signInEvent(authOptions())({
				user: AUTHENTICATED_USER,
				account: { ...WORKOS_ACCOUNT, provider: "google" },
				profile: { email: "alex@company.example", email_verified: true },
				isNewUser: false,
			} as never),
		).resolves.toBeUndefined();
		error.mockRestore();
	});
});
