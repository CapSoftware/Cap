export function getClientErrorMessage(
	error: unknown,
	fallback: string,
): string {
	if (!(error instanceof Error) || "digest" in error) return fallback;

	const message = error.message.trim();
	if (
		!message ||
		/Minified React error #\d+/.test(message) ||
		message.includes("An error occurred in the Server Components render")
	) {
		return fallback;
	}

	return message;
}
