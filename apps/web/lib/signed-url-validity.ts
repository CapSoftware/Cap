import type { Video } from "@cap/web-domain";
import { Option } from "effect";

const HOUR_SECONDS = 60 * 60;

export const PLAYBACK_URL_EXPIRES_SECONDS = 24 * HOUR_SECONDS;
export const STREAM_URL_MIN_SECONDS = 12 * HOUR_SECONDS;
export const STREAM_URL_WINDOW_SECONDS = 6 * HOUR_SECONDS;
export const DEFAULT_SIGNED_URL_EXPIRES_SECONDS = HOUR_SECONDS;

export type SignedUrlValidity = {
	signingDate?: Date;
	expiresIn: number;
};

export type LinkExpirySigningContext = {
	linkExpiresAt: Date | Option.Option<Date> | null | undefined;
	linkExpiryAction?:
		| Video.LinkExpiryAction
		| Option.Option<Video.LinkExpiryAction>
		| null
		| undefined;
	viewerIsOwner?: boolean;
};

export function unwrapOptionalValue<T>(
	value: T | Option.Option<T> | null | undefined,
): T | null {
	if (value === null || value === undefined) return null;
	if (Option.isOption(value)) return Option.getOrNull(value);
	return value;
}

export const playbackUrlValidity = (): SignedUrlValidity => ({
	expiresIn: PLAYBACK_URL_EXPIRES_SECONDS,
});

export function windowedUrlValidity(
	now: number,
	minSeconds: number,
	windowSeconds: number,
): { signingDate: Date; expiresIn: number } {
	const windowMs = windowSeconds * 1000;
	return {
		signingDate: new Date(Math.floor(now / windowMs) * windowMs),
		expiresIn: windowSeconds + minSeconds,
	};
}

export const streamUrlValidity = (now: number = Date.now()) =>
	windowedUrlValidity(now, STREAM_URL_MIN_SECONDS, STREAM_URL_WINDOW_SECONDS);

// Signed S3/CloudFront/Drive URLs bypass VideosPolicy once minted, so a
// non-owner must never receive a URL that outlives `linkExpiresAt`.
export function capValidityToLinkExpiry(
	base: SignedUrlValidity,
	context: LinkExpirySigningContext,
	now: number = Date.now(),
): SignedUrlValidity | null {
	if (context.viewerIsOwner) return base;
	const expiresAt = unwrapOptionalValue(context.linkExpiresAt);
	if (!expiresAt) return base;

	const action = unwrapOptionalValue(context.linkExpiryAction);
	const remainingSeconds = Math.floor((expiresAt.getTime() - now) / 1000);
	if (remainingSeconds <= 0) {
		if (action === "delete") return null;
		// Callers already ran VideosPolicy.canView before signing: the only
		// non-owners who reach signing after a non-delete deadline are explicit
		// org/space/email-grant members whose access continues after revoke.
		return base;
	}

	return {
		expiresIn: Math.max(1, Math.min(base.expiresIn, remainingSeconds)),
	};
}

export function capSecondsToLinkExpiry(
	defaultSeconds: number,
	context: LinkExpirySigningContext,
	now: number = Date.now(),
): number | null {
	const capped = capValidityToLinkExpiry(
		{ expiresIn: defaultSeconds },
		context,
		now,
	);
	return capped ? capped.expiresIn : null;
}
