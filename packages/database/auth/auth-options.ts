import crypto from "node:crypto";
import { buildEnv, serverEnv } from "@cap/env";
import { User } from "@cap/web-domain";
import { and, eq } from "drizzle-orm";
import type { NextAuthOptions } from "next-auth";
import { getServerSession as _getServerSession } from "next-auth";
import type { Adapter } from "next-auth/adapters";
import { decode, type JWT, type JWTDecodeParams } from "next-auth/jwt";
import AppleProvider from "next-auth/providers/apple";
import CredentialsProvider from "next-auth/providers/credentials";
import EmailProvider from "next-auth/providers/email";
import GoogleProvider from "next-auth/providers/google";
import type { Provider } from "next-auth/providers/index";
import WorkOSProvider from "next-auth/providers/workos";
import { getEmailDeliveryStatus, sendEmail } from "../emails/config.ts";
import { db } from "../index.ts";
import {
	DUB_CLICK_ID_COOKIE,
	DUB_PARTNER_DATA_COOKIE,
	dubCookieDomain,
	parseDubClickId,
	trackReferralLead,
} from "../referrals.ts";
import { accounts, users } from "../schema.ts";
import { isDisposableEmailSignup } from "./disposable-signup.ts";
import {
	isBlockedAccountEmail,
	isEmailAllowedForSignup,
	isEmailBlockedFromSignup,
	normalizeEmailAddress,
	normalizeSignInEmail,
} from "./domain-utils.ts";
import { DrizzleAdapter } from "./drizzle-adapter.ts";
import { signInTimestamp } from "./fresh-sign-in.ts";
import { GoogleOneTapProvider } from "./google-one-tap.ts";
import { oidcEmailVerification } from "./oidc-email-verification.ts";
import { verifyPasskeySignIn } from "./passkeys.ts";
import { recordProvenEmail } from "./proven-email.ts";
import {
	provisionSsoMembership,
	type SsoAuthContext,
	type ValidatedSsoIdentity,
	validateSsoSignIn,
} from "./sso.ts";
import { ssoLoginErrorPath } from "./sso-state.ts";
import { findUserByStoredEmail } from "./stored-email.ts";

export const maxDuration = 120;

const OTP_CODE_MAX_AGE_SECONDS = 10 * 60;

// authOptions() is rebuilt per request (getServerSession, getCurrentUser), so
// the trusted-proxy warning is gated at module scope to log once per process.
let trustedProxyWarned = false;

async function verifySessionToken<
	T extends { authSessionVersion: number; email: string },
>(
	params: JWTDecodeParams,
	loadUser: (userId: User.UserId) => Promise<T | undefined>,
): Promise<{ token: JWT; user: T | null } | null> {
	const token = await decode(params);
	if (!token) return null;
	// A blocked email loses its existing sessions, not just new sign-ins.
	if (typeof token.email === "string" && isBlockedAccountEmail(token.email))
		return null;

	const userId = typeof token.id === "string" ? token.id : null;
	if (!userId) return { token, user: null };

	const user = await loadUser(User.UserId.make(userId));

	if (!user || isBlockedAccountEmail(user.email)) return null;

	const sessionVersion =
		typeof token.sessionVersion === "number" ? token.sessionVersion : 0;

	if (sessionVersion !== user.authSessionVersion) return null;

	return { token, user };
}

export async function decodeSessionToken(
	params: JWTDecodeParams,
): Promise<JWT | null> {
	const verified = await verifySessionToken(params, async (userId) => {
		const [user] = await db()
			.select({
				authSessionVersion: users.authSessionVersion,
				email: users.email,
			})
			.from(users)
			.where(eq(users.id, userId))
			.limit(1);
		return user;
	});
	return verified?.token ?? null;
}

// The session check already reads the user's row, so read the whole row there
// and return it with the session instead of reading users a second time. The
// row is held by this call only.
export async function getServerSessionWithUser() {
	const verified: { user: typeof users.$inferSelect | null } = { user: null };
	const options = authOptions();
	options.jwt = {
		...options.jwt,
		decode: async (params) => {
			verified.user = null;
			const result = await verifySessionToken(params, async (userId) => {
				const [user] = await db()
					.select()
					.from(users)
					.where(eq(users.id, userId))
					.limit(1);
				return user;
			});
			verified.user = result?.user ?? null;
			return result?.token ?? null;
		},
	};
	const session = await _getServerSession(options);
	return { session, user: session ? verified.user : null };
}

// Credits a new account to the partner link it came from. Runs inside the
// NextAuth callback, so it must never throw: a Dub outage cannot block sign-up.
async function trackReferralSignup(user: {
	id: string;
	email?: string | null;
	name?: string | null;
	image?: string | null;
}) {
	try {
		const { cookies, headers } = await import("next/headers");
		const cookieStore = await cookies();
		const clickId = parseDubClickId(
			cookieStore.get(DUB_CLICK_ID_COOKIE)?.value,
		);
		if (!clickId) return;

		const tracked = await trackReferralLead({
			clickId,
			user: {
				id: user.id,
				email: user.email,
				name: user.name,
				image: user.image,
			},
		});
		if (!tracked) return;

		// The click now belongs to this user; clear it so another account
		// created in the same browser is not credited to the same partner.
		const domain = dubCookieDomain((await headers()).get("host") ?? "");
		for (const name of [DUB_CLICK_ID_COOKIE, DUB_PARTNER_DATA_COOKIE]) {
			cookieStore.set(name, "", { domain, path: "/", maxAge: 0 });
		}
	} catch (error) {
		console.error("[referrals] Failed to track referral sign-up", {
			userId: user.id,
			error: error instanceof Error ? error.message : String(error),
		});
	}
}

const OIDC_PROVIDER_ID = "oidc";

type OidcClaims = {
	sub: string;
	email?: string;
	email_verified?: unknown;
	name?: string;
	preferred_username?: string;
	picture?: string;
};

export type AuthHooks = {
	onUserCreated?: () => void;
	onEmailVerificationRequest?: (address: string) => Promise<boolean | string>;
};

export const authOptions = (
	ssoContext?: SsoAuthContext,
	hooks?: AuthHooks,
): NextAuthOptions => {
	let _adapter: Adapter | undefined;
	let _providers: Provider[] | undefined;
	let validatedSsoIdentity: ValidatedSsoIdentity | null = null;
	let restrictOidcLinkToNewUser = false;

	return {
		get adapter() {
			if (_adapter) return _adapter;
			_adapter = DrizzleAdapter(db(), {
				getSsoIdentity: () => validatedSsoIdentity,
				onUserCreated: hooks?.onUserCreated,
				isOidcLinkRestrictedToNewUser: () => restrictOidcLinkToNewUser,
			});
			return _adapter;
		},
		debug: process.env.NODE_ENV !== "production",
		session: {
			strategy: "jwt",
		},
		jwt: {
			decode: decodeSessionToken,
		},
		get secret() {
			return serverEnv().NEXTAUTH_SECRET;
		},
		pages: {
			signIn: "/login",
		},
		get providers() {
			if (_providers) return _providers;
			const appleClientId = serverEnv().APPLE_CLIENT_ID;
			const appleClientSecret = serverEnv().APPLE_CLIENT_SECRET;
			const oidcIssuer = serverEnv().OIDC_ISSUER;
			const oidcClientId = serverEnv().OIDC_CLIENT_ID;
			const oidcClientSecret = serverEnv().OIDC_CLIENT_SECRET;
			const trustedProxyEnabled =
				serverEnv().TRUSTED_PROXY_AUTH_HEADER &&
				serverEnv().TRUSTED_PROXY_AUTH_EMAIL &&
				serverEnv().TRUSTED_PROXY_AUTH_SECRET?.trim();
			if (!trustedProxyWarned && trustedProxyEnabled) {
				trustedProxyWarned = true;
				console.warn(
					"[auth] trusted-proxy sign-in is ENABLED. Keep the origin private and use an authenticating reverse proxy that strips client-sent copies of both the trust and secret headers and sets them only on owner-authenticated requests.",
				);
			}
			_providers = [
				...(oidcIssuer && oidcClientId && oidcClientSecret
					? [
							{
								id: OIDC_PROVIDER_ID,
								name: serverEnv().OIDC_NAME || "SSO",
								type: "oauth" as const,
								wellKnown: `${oidcIssuer.replace(/\/$/, "")}/.well-known/openid-configuration`,
								issuer: oidcIssuer,
								clientId: oidcClientId,
								clientSecret: oidcClientSecret,
								idToken: true,
								checks: ["state" as const, "pkce" as const],
								authorization: { params: { scope: "openid email profile" } },
								// Email-based linking is gated in the signIn callback and adapter
								// because a generic issuer is not known to verify addresses.
								allowDangerousEmailAccountLinking: true,
								profile(profile: OidcClaims) {
									const email = profile.email?.trim().toLowerCase();
									return {
										id: profile.sub,
										name:
											profile.name ||
											profile.preferred_username ||
											email?.split("@")[0] ||
											profile.sub,
										email,
										image: profile.picture ?? null,
									};
								},
							},
						]
					: []),
				...(appleClientId && appleClientSecret
					? [
							AppleProvider({
								clientId: appleClientId,
								clientSecret: appleClientSecret,
							}),
						]
					: []),
				GoogleProvider({
					clientId: serverEnv().GOOGLE_CLIENT_ID as string,
					clientSecret: serverEnv().GOOGLE_CLIENT_SECRET as string,
					authorization: {
						params: {
							scope: [
								"https://www.googleapis.com/auth/userinfo.email",
								"https://www.googleapis.com/auth/userinfo.profile",
							].join(" "),
							prompt: "select_account",
						},
					},
				}),
				...(serverEnv().GOOGLE_CLIENT_ID && serverEnv().GOOGLE_CLIENT_SECRET
					? [GoogleOneTapProvider()]
					: []),
				...(serverEnv().WORKOS_CLIENT_ID && serverEnv().WORKOS_API_KEY
					? [
							WorkOSProvider({
								clientId: serverEnv().WORKOS_CLIENT_ID as string,
								clientSecret: serverEnv().WORKOS_API_KEY as string,
								checks: ["state", "pkce"],
								allowDangerousEmailAccountLinking: true,
								profile(profile) {
									return {
										id: profile.id,
										name:
											[profile.first_name, profile.last_name]
												.filter(Boolean)
												.join(" ") ||
											profile.email?.split("@")[0] ||
											profile.id,
										email: profile.email?.trim().toLowerCase(),
										image: null,
									};
								},
							}),
						]
					: []),
				...(trustedProxyEnabled
					? [
							CredentialsProvider({
								id: "trusted-proxy",
								name: "Reverse Proxy",
								credentials: {},
								// SECURITY: this header is trusted ONLY because the operator
								// opted in via env, asserting Cap runs behind a reverse proxy
								// that strips client-sent copies of both trust headers and sets
								// them only on owner-authenticated requests. Never enable without such a
								// proxy — it would be a login bypass. Fails closed below.
								async authorize(_credentials, req) {
									const env = serverEnv();
									const header = env.TRUSTED_PROXY_AUTH_HEADER?.toLowerCase();
									const email = env.TRUSTED_PROXY_AUTH_EMAIL?.toLowerCase();
									const secret = env.TRUSTED_PROXY_AUTH_SECRET;
									if (!header || !email || !secret?.trim()) return null;
									// The router is the sole authority for this header (it strips
									// any client-sent copy), so its presence means the request was
									// owner-authenticated. Fail closed on anything else.
									if (req?.headers?.[header] !== "true") return null;

									// Always require the proxy's secret, even if a caller can reach
									// the origin directly. Compare fixed-size digests in constant time.
									const provided = req?.headers?.["x-trusted-proxy-secret"];
									if (typeof provided !== "string" || !provided) return null;
									const digest = (s: string) =>
										crypto.createHash("sha256").update(s).digest();
									if (!crypto.timingSafeEqual(digest(provided), digest(secret)))
										return null;

									const [user] = await db()
										.select({
											id: users.id,
											email: users.email,
											name: users.name,
											image: users.image,
										})
										.from(users)
										.where(eq(users.email, email))
										.limit(1);
									if (!user) return null;

									return {
										id: user.id,
										email: user.email,
										name: user.name,
										image: user.image,
									};
								},
							}),
						]
					: []),
				CredentialsProvider({
					id: "passkey",
					name: "Passkey",
					credentials: {},
					async authorize(credentials) {
						const user = await verifyPasskeySignIn(
							(credentials as Record<string, unknown> | undefined)?.response,
						).catch((error: unknown) => {
							console.error("[passkeys] Sign-in verification failed", {
								error: error instanceof Error ? error.message : String(error),
							});
							return null;
						});
						if (!user) return null;
						return {
							id: user.id,
							email: user.email,
							name: user.name,
							image: user.image,
						};
					},
				}),
				EmailProvider({
					// next-auth defaults to 24h, but the code is 6 digits and the
					// verify path has no attempt limiting, so a day-long window is a
					// practical brute-force target. The OTP email and the dev console
					// have always told users 10 minutes; this makes that true.
					maxAge: OTP_CODE_MAX_AGE_SECONDS,
					normalizeIdentifier(identifier) {
						const email = normalizeSignInEmail(identifier);
						if (!email) throw new Error("Invalid email address format.");
						return email;
					},
					async generateVerificationToken() {
						return crypto.randomInt(100000, 1000000).toString();
					},
					async sendVerificationRequest({ identifier, token }) {
						const emailStatus = getEmailDeliveryStatus();
						if (!emailStatus.configured) {
							if (
								process.env.NODE_ENV === "production" &&
								buildEnv.NEXT_PUBLIC_IS_CAP === "true"
							) {
								throw new Error(emailStatus.reason);
							}
							console.log("\n");
							console.log(
								"━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━",
							);
							console.log("🔐 VERIFICATION CODE (email delivery disabled)");
							console.log(`ℹ️  ${emailStatus.reason}`);
							console.log(
								"━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━",
							);
							console.log(`📧 Email: ${identifier}`);
							console.log(`🔢 Code: ${token}`);
							console.log(
								`⏱  Expires in: ${OTP_CODE_MAX_AGE_SECONDS / 60} minutes`,
							);
							console.log(
								"━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━",
							);
							console.log("\n");
						} else {
							const { OTPEmail } = await import("../emails/otp-email");
							const email = OTPEmail({ code: token, email: identifier });
							const delivery = await sendEmail({
								email: identifier,
								subject: `Your Cap Verification Code`,
								react: email,
							});
							if (delivery?.error) {
								throw new Error(
									`Failed to send verification email: ${delivery.error.message}`,
								);
							}
						}
					},
				}),
			];

			return _providers;
		},
		cookies: {
			sessionToken: {
				name: `next-auth.session-token`,
				options: {
					httpOnly: true,
					sameSite: "none",
					path: "/",
					secure: true,
				},
			},
			callbackUrl: {
				name: "next-auth.callback-url",
				options: {
					httpOnly: true,
					sameSite: "none",
					path: "/",
					secure: true,
				},
			},
			pkceCodeVerifier: {
				name: "next-auth.pkce.code_verifier",
				options: {
					httpOnly: true,
					sameSite: "none",
					path: "/",
					secure: true,
					maxAge: 60 * 15,
				},
			},
		},
		callbacks: {
			async signIn({ user, email, credentials, account, profile }) {
				if (account?.provider === OIDC_PROVIDER_ID) {
					const claims = profile as OidcClaims | undefined;
					if (!claims?.email) return "/login?error=OidcEmailUnverified";
					const emailVerification = oidcEmailVerification(
						claims.email_verified,
					);
					if (emailVerification !== "verified") {
						if (
							emailVerification !== "unknown" ||
							!serverEnv().OIDC_ALLOW_UNKNOWN_EMAIL_VERIFICATION
						) {
							return "/login?error=OidcEmailUnverified";
						}
						restrictOidcLinkToNewUser = true;

						// The provider allows email-based linking for verified addresses, so
						// unknown-verification sign-ins must stop before next-auth can link
						// them to an existing unlinked account with the same address. The
						// adapter repeats this restriction at link time because this lookup
						// can race a concurrent signup.
						const [linkedAccount] = await db()
							.select({ userId: accounts.userId })
							.from(accounts)
							.where(
								and(
									eq(accounts.provider, OIDC_PROVIDER_ID),
									eq(accounts.providerAccountId, account.providerAccountId),
								),
							)
							.limit(1);
						if (!linkedAccount) {
							const existingUser = await findUserByStoredEmail(
								db(),
								claims.email.trim().toLowerCase(),
							);
							if (existingUser) return "/login?error=OAuthAccountNotLinked";
						}
					}
				}
				if (account?.provider === "workos") {
					validatedSsoIdentity = null;
					try {
						validatedSsoIdentity = await validateSsoSignIn(
							profile,
							account.providerAccountId,
							ssoContext,
						);
					} catch {
						return ssoLoginErrorPath(
							"SsoSignInFailed",
							ssoContext?.intent?.returnTo,
						);
					}
				}
				const rawEmail =
					user?.email ||
					(typeof email === "string"
						? email
						: typeof credentials?.email === "string"
							? credentials.email
							: null);
				if (!rawEmail || typeof rawEmail !== "string") return true;
				const userEmail = normalizeEmailAddress(rawEmail);

				if (
					isEmailBlockedFromSignup(
						userEmail,
						serverEnv().CAP_BLOCKED_SIGNUP_DOMAINS,
					)
				) {
					console.warn(`Sign-in blocked for email: ${userEmail}`);
					return "/login?error=SignupBlocked";
				}

				if (
					account?.provider !== "workos" &&
					account?.provider !== OIDC_PROVIDER_ID &&
					(await isDisposableEmailSignup(userEmail))
				) {
					console.warn(`Sign-up refused for disposable email: ${userEmail}`);
					return "/login?error=DisposableEmail";
				}

				const allowedDomains = serverEnv().CAP_ALLOWED_SIGNUP_DOMAINS;
				if (allowedDomains) {
					const [existingUser] = await db()
						.select()
						.from(users)
						.where(eq(users.email, userEmail))
						.limit(1);
					if (
						!existingUser &&
						!isEmailAllowedForSignup(userEmail, allowedDomains)
					) {
						console.warn(`Signup blocked for email domain: ${userEmail}`);
						return false;
					}
				}

				if (email?.verificationRequest && hooks?.onEmailVerificationRequest) {
					return hooks.onEmailVerificationRequest(userEmail);
				}
				return true;
			},
			async session({ token, session }) {
				if (!session.user) return session;

				if (token?.id && typeof token.id === "string") {
					(session.user as { id: string }).id = token.id;
					session.user.name = token.name ?? null;
					session.user.email = token.email ?? null;
					session.user.image = token.picture ?? null;
				}
				if (typeof token?.authTime === "number") {
					(session as { authTime?: number }).authTime = token.authTime;
				}
				if (typeof token?.authMethod === "string") {
					(session as { authMethod?: string }).authMethod = token.authMethod;
				}

				return session;
			},
			async jwt({ token, user, account }) {
				if (account?.provider === "workos") {
					if (!user || !validatedSsoIdentity) {
						throw new Error("The SSO sign-in was not verified.");
					}
					await provisionSsoMembership(
						User.UserId.make(user.id),
						validatedSsoIdentity,
					);
				}
				if (user || !token.id) {
					const [dbUser] = await db()
						.select({
							id: users.id,
							name: users.name,
							lastName: users.lastName,
							email: users.email,
							image: users.image,
							authSessionVersion: users.authSessionVersion,
						})
						.from(users)
						.where(
							user
								? eq(users.id, User.UserId.make(user.id))
								: eq(users.email, (token.email || "").toLowerCase()),
						)
						.limit(1);

					if (!dbUser) {
						if (user) {
							token.id = user?.id;
							token.authTime = signInTimestamp();
							token.authMethod = account?.provider;
						}
						return token;
					}

					return {
						id: dbUser.id,
						name: dbUser.name,
						lastName: dbUser.lastName,
						email: dbUser.email,
						picture: dbUser.image,
						sessionVersion: dbUser.authSessionVersion,
						...(user
							? {
									authTime: signInTimestamp(),
									authMethod: account?.provider,
								}
							: typeof token.authTime === "number"
								? {
										authTime: token.authTime,
										authMethod:
											typeof token.authMethod === "string"
												? token.authMethod
												: undefined,
									}
								: {}),
					};
				}

				return token;
			},
		},
		events: {
			async signIn({ user, account, profile, isNewUser }) {
				if (isNewUser && user?.id) await trackReferralSignup(user);
				if (!user?.id) return;
				try {
					await recordProvenEmail(User.UserId.make(user.id), {
						provider: account?.provider,
						profile,
						idToken: account?.id_token,
						oneTapEmail: (user as { provenEmail?: unknown }).provenEmail,
						ssoEmail:
							account?.provider === "workos"
								? (validatedSsoIdentity?.email ?? null)
								: null,
					});
				} catch (error) {
					console.error("[auth] Could not record a proven email", {
						provider: account?.provider,
						error: error instanceof Error ? error.message : String(error),
					});
				}
			},
		},
	};
};

export const getServerSession = () => _getServerSession(authOptions());
