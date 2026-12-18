export const COMMENT_RATE_LIMITED_COPY =
	"You're commenting too fast. Try again in a minute.";

/**
 * Thrown on the client when the server says the author is rate limited.
 * Server action errors reach production clients as an opaque digest, so the
 * reason has to travel as a return value and be rethrown here.
 */
export class CommentRateLimitedError extends Error {
	constructor() {
		super(COMMENT_RATE_LIMITED_COPY);
		this.name = "CommentRateLimitedError";
	}
}

export type CommentRateLimitedResult = { ok: false; reason: "rate_limited" };

export function isCommentRateLimitedResult(
	value: unknown,
): value is CommentRateLimitedResult {
	return (
		typeof value === "object" &&
		value !== null &&
		"ok" in value &&
		value.ok === false &&
		"reason" in value &&
		value.reason === "rate_limited"
	);
}

export function commentErrorMessage(error: unknown, fallback: string): string {
	return error instanceof CommentRateLimitedError ? error.message : fallback;
}
