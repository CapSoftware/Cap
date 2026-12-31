import { getCurrentUser } from "@cap/database/auth/session";
import { redirect } from "next/navigation";

export async function GET() {
	if (!(await getCurrentUser())) {
		redirect("/login?next=%2Fdashboard%2Frecording-recovery");
	}

	return new Response(
		`<!doctype html>
<html lang="en">
<head>
	<meta charset="utf-8">
	<meta name="viewport" content="width=device-width, initial-scale=1">
	<title>Recover a recording · Cap</title>
	<link rel="icon" href="/cap-icon.svg">
	<link rel="stylesheet" href="/recording-recovery.css">
	<script type="module" src="/recording-recovery.js"></script>
</head>
<body>
	<main>
		<header><img src="/cap-icon.svg" width="34" height="34" alt="">Cap</header>
		<h1>Recover a recording</h1>
		<p>Use the same computer and browser profile you recorded with. Keep the original recorder tab open if you still have it.</p>
		<p>This checks for video saved in this browser, including unfinished recordings. Nothing is uploaded or deleted.</p>
		<button id="scan" type="button" disabled>Check this browser</button>
		<noscript>Enable JavaScript to check for recordings.</noscript>
		<p id="status" role="status"></p>
		<ul aria-label="Local recordings"></ul>
	</main>
</body>
</html>`,
		{
			headers: {
				"Content-Type": "text/html; charset=utf-8",
				"Cache-Control": "private, no-store",
				"X-Robots-Tag": "noindex, nofollow",
				"Content-Security-Policy":
					"default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; font-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
			},
		},
	);
}
