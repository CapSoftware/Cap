import type { MiddlewareHandler } from "hono";
import { validateMediaServerSecret } from "./auth";
import {
	assertMediaUrlAllowed,
	MediaAddressError,
	MediaRedirectError,
} from "./media-address-guard";
export function blockedUrlPayload(
	error: unknown,
): { error: string; code: "URL_NOT_ALLOWED"; details: string } | null {
	if (
		!(error instanceof MediaAddressError) &&
		!(error instanceof MediaRedirectError)
	)
		return null;
	return {
		error: "URL not allowed",
		code: "URL_NOT_ALLOWED",
		details: error.message,
	};
}

const URL_KEY = /urls?$/i;

export function collectUrls(input: unknown, key = ""): string[] {
	if (typeof input === "string") {
		return URL_KEY.test(key) && /^[a-z][a-z0-9+.-]*:/i.test(input)
			? [input]
			: [];
	}
	if (Array.isArray(input)) {
		return input.flatMap((item) => collectUrls(item, key));
	}
	if (input && typeof input === "object") {
		return Object.entries(input).flatMap(([childKey, value]) =>
			collectUrls(value, childKey),
		);
	}
	return [];
}

export const checkMediaRequestUrls: MiddlewareHandler = async (c, next) => {
	if (c.req.method !== "POST" || !validateMediaServerSecret(c)) return next();
	let body: unknown;
	try {
		body = await c.req.json();
	} catch {
		return next();
	}
	try {
		await Promise.all(
			[...new Set(collectUrls(body))].map((url) => assertMediaUrlAllowed(url)),
		);
	} catch (error) {
		const blocked = blockedUrlPayload(error);
		if (blocked) return c.json(blocked, 400);
		throw error;
	}
	return next();
};
