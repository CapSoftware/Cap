import { HttpServerResponse } from "@effect/platform";
import { escapeHtmlAttribute } from "./desktop-session";

export const mobileSessionHeaders = {
	"Cache-Control": "private, no-store",
	"Referrer-Policy": "no-referrer",
};

export function isMobileSessionApprovalRequest(
	headers: Record<string, string>,
	deploymentOrigin: string,
) {
	const fetchSite = headers["sec-fetch-site"];
	if (fetchSite !== undefined) return fetchSite === "same-origin";
	return headers.origin === new URL(deploymentOrigin).origin;
}

export function renderMobileSessionConsent(
	account: { id: string; email: string },
	redirectUri?: string,
	provider?: "apple" | "google",
) {
	const redirectField = redirectUri
		? `<input type="hidden" name="redirectUri" value="${escapeHtmlAttribute(redirectUri)}">`
		: "";
	const providerField = provider
		? `<input type="hidden" name="provider" value="${provider}">`
		: "";
	return HttpServerResponse.html(`<!doctype html>
<html lang="en">
	<head>
		<meta charset="utf-8">
		<meta name="viewport" content="width=device-width, initial-scale=1">
		<meta name="robots" content="noindex">
		<title>Sign in to Cap</title>
		<style>
			body { margin: 0; min-height: 100vh; display: grid; place-items: center; font: 1rem/1.5 system-ui, sans-serif; background: #f4f4f5; color: #18181b; }
			main { margin: 1rem; padding: 2rem; max-width: 24rem; background: #fff; border: 1px solid #e4e4e7; border-radius: 1rem; overflow-wrap: anywhere; }
			h1 { margin-top: 0; font-size: 1.25rem; }
			button { min-height: 44px; padding: 0.5rem 1rem; border: 0; border-radius: 0.5rem; color: #fff; background: #1c4dda; font: inherit; font-weight: 600; cursor: pointer; }
		</style>
	</head>
	<body>
		<main>
			<h1>Sign in to the Cap mobile app</h1>
			<p>Continue as <strong>${escapeHtmlAttribute(account.email)}</strong> if you opened this page from the Cap app.</p>
			<p>Continuing signs out any previous Cap mobile session.</p>
			<form method="post" action="approve">
				<input type="hidden" name="accountId" value="${escapeHtmlAttribute(account.id)}">
				${redirectField}
				${providerField}
				<button type="submit">Continue to Cap</button>
			</form>
		</main>
	</body>
</html>`).pipe(
		HttpServerResponse.setHeaders({
			...mobileSessionHeaders,
			"Referrer-Policy": "same-origin",
			"Content-Security-Policy":
				"default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; frame-ancestors 'none'",
			"X-Frame-Options": "DENY",
		}),
	);
}
