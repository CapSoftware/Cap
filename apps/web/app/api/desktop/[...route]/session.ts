import { db } from "@cap/database";
import { decodeSessionToken } from "@cap/database/auth/auth-options";
import {
	getBrowserCredentialSession,
	getCurrentUser,
} from "@cap/database/auth/session";
import { authApiKeys, users } from "@cap/database/schema";
import { serverEnv } from "@cap/env";
import type { User } from "@cap/web-domain";
import { and, count, desc, eq, gt, inArray, ne } from "drizzle-orm";
import { Hono } from "hono";
import { getCookie } from "hono/cookie";
import {
	buildDesktopCallbackParams,
	buildLoopbackCallbackUrl,
	createDesktopConsentPage,
	createDesktopRedirectPage,
	type DesktopSessionRequest,
	desktopSessionApprovalFormSchema,
	desktopSessionRequestParams,
	desktopSessionRequestQuerySchema,
} from "@/lib/desktop-session";
import { isRateLimited, RATE_LIMIT_IDS } from "@/lib/rate-limit";
import { shouldRefuseTorExit } from "@/lib/tor-exit-gate";
import { zValidator } from "@/utils/zod-validator";

export const app = new Hono();

app.use("*", async (c, next) => {
	c.header("Cache-Control", "private, no-store");
	c.header("Content-Security-Policy", "frame-ancestors 'none'");
	c.header("Referrer-Policy", "no-referrer");
	c.header("X-Frame-Options", "DENY");
	await next();
});

app.get(
	"/request",
	zValidator("query", desktopSessionRequestQuerySchema),
	async (c) => {
		const redirectOrigin = getDeploymentOrigin();
		if (await shouldRefuseTorExit("desktop-session", c.req.raw.headers)) {
			const blockedUrl = new URL("/login", redirectOrigin);
			blockedUrl.searchParams.set("error", "SignupBlocked");
			return c.redirect(blockedUrl);
		}

		const request = c.req.valid("query");
		const user = await getCurrentUser();
		if (!user)
			return c.redirect(
				loginRedirectUrl(consentUrl(redirectOrigin, c.req.path, request)),
			);

		c.header(
			"Content-Security-Policy",
			"default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'",
		);
		c.header("Referrer-Policy", "same-origin");
		return c.html(createDesktopConsentPage(user, request));
	},
);

app.post(
	"/approve",
	async (c, next) => {
		const fetchSite = c.req.header("Sec-Fetch-Site");
		const sameOrigin =
			fetchSite === undefined
				? c.req.header("Origin") === new URL(getDeploymentOrigin()).origin
				: fetchSite === "same-origin";
		if (!sameOrigin) return c.text("Forbidden", 403);
		await next();
	},
	zValidator("form", desktopSessionApprovalFormSchema),
	async (c) => {
		const redirectOrigin = getDeploymentOrigin();
		const request = c.req.valid("form");
		const { port, platform, type, state, accountId } = request;
		const consent = consentUrl(redirectOrigin, c.req.path, request);
		const reauthenticate = () => c.redirect(loginRedirectUrl(consent), 303);

		if (await shouldRefuseTorExit("desktop-session", c.req.raw.headers)) {
			const blockedUrl = new URL("/login", redirectOrigin);
			blockedUrl.searchParams.set("error", "SignupBlocked");
			return c.redirect(blockedUrl, 303);
		}

		const session = await getBrowserCredentialSession();
		if (!session) return reauthenticate();
		if (session.id !== accountId) return c.redirect(consent, 303);

		let data:
			| { type: "token"; token: string; expires: string }
			| { type: "api_key"; api_key: string };

		if (type === "session") {
			const token = getCookie(c, "next-auth.session-token");
			if (token === undefined) return reauthenticate();

			const decodedToken = await decodeSessionToken({
				token,
				secret: serverEnv().NEXTAUTH_SECRET,
			});

			if (decodedToken?.id !== session.id) return reauthenticate();

			data = {
				type: "token",
				token,
				expires: String(decodedToken.exp),
			};
		} else {
			const result = (await isRateLimited(RATE_LIMIT_IDS.DESKTOP_KEY_MINT, {
				key: `desktop-key-mint:${session.id}`,
				headers: c.req.raw.headers,
			}))
				? ({ status: "limited" } as const)
				: await createDesktopApiKey(session.id, session.authSessionVersion);
			if (result.status === "expired") return reauthenticate();
			if (result.status === "limited") {
				return c.text(
					"Too many sign-ins in the last hour. Try again later.",
					429,
					{
						"Retry-After": String(DESKTOP_API_KEY_WINDOW_MS / 1000),
					},
				);
			}
			data = { type: "api_key", api_key: result.apiKey };
		}

		const params = buildDesktopCallbackParams(data, session.id, state);
		const localhostUrl =
			port !== undefined ? buildLoopbackCallbackUrl(port, params) : undefined;
		const deepLinkUrl = `cap-desktop://signin?${params}`;

		if (platform === "web" && localhostUrl) {
			return c.redirect(localhostUrl, 303);
		}

		if (platform === "desktop" && localhostUrl) {
			return c.html(createDesktopRedirectPage(deepLinkUrl, localhostUrl));
		}

		return c.redirect(deepLinkUrl, 303);
	},
);

function consentUrl(
	origin: string,
	path: string,
	request: DesktopSessionRequest,
) {
	const continuation = new URL("request", new URL(path, origin));
	continuation.search = desktopSessionRequestParams(request).toString();
	return continuation;
}

function loginRedirectUrl(consent: URL) {
	const login = new URL("/login", consent);
	login.searchParams.set("next", consent.toString());
	return login;
}

const MAX_DESKTOP_API_KEYS_PER_USER = 20;
const DESKTOP_API_KEYS_PER_HOUR = 20;
const DESKTOP_API_KEY_WINDOW_MS = 60 * 60 * 1000;
const STALE_DESKTOP_API_KEY_BATCH = 1000;

async function createDesktopApiKey(
	userId: User.UserId,
	authSessionVersion: number,
) {
	const id = crypto.randomUUID();
	return db().transaction(async (tx) => {
		const [user] = await tx
			.select({ authSessionVersion: users.authSessionVersion })
			.from(users)
			.where(eq(users.id, userId))
			.for("update");
		if (user?.authSessionVersion !== authSessionVersion)
			return { status: "expired" } as const;
		const [recent] = await tx
			.select({ total: count() })
			.from(authApiKeys)
			.where(
				and(
					eq(authApiKeys.userId, userId),
					eq(authApiKeys.source, "desktop"),
					gt(
						authApiKeys.createdAt,
						new Date(Date.now() - DESKTOP_API_KEY_WINDOW_MS),
					),
				),
			);
		if (Number(recent?.total ?? 0) >= DESKTOP_API_KEYS_PER_HOUR)
			return { status: "limited" } as const;
		await tx.insert(authApiKeys).values({ id, userId, source: "desktop" });
		for (;;) {
			const staleKeys = await tx
				.select({ id: authApiKeys.id })
				.from(authApiKeys)
				.where(
					and(
						eq(authApiKeys.userId, userId),
						eq(authApiKeys.source, "desktop"),
						ne(authApiKeys.id, id),
					),
				)
				.orderBy(desc(authApiKeys.createdAt), desc(authApiKeys.id))
				.limit(STALE_DESKTOP_API_KEY_BATCH)
				.offset(MAX_DESKTOP_API_KEYS_PER_USER - 1);
			if (staleKeys.length === 0) break;
			await tx.delete(authApiKeys).where(
				inArray(
					authApiKeys.id,
					staleKeys.map((key) => key.id),
				),
			);
			if (staleKeys.length < STALE_DESKTOP_API_KEY_BATCH) break;
		}
		return { status: "minted", apiKey: id } as const;
	});
}

function getDeploymentOrigin() {
	const webUrl = serverEnv().WEB_URL;
	const vercelEnv = serverEnv().VERCEL_ENV;

	if (!vercelEnv || vercelEnv === "production") {
		return webUrl;
	}

	if (vercelEnv === "preview") {
		const branchHost = serverEnv().VERCEL_BRANCH_URL_HOST;
		if (branchHost?.endsWith(".vercel.app")) {
			return `https://${branchHost}`;
		}
	}

	return webUrl;
}
