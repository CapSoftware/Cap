import { keepEarlyFailures } from "./lib/early-failures";

// The Sentry SDK is about 35 KB gzipped and no page needs it to start, so it
// loads after the page has, or at once if something fails before then.
if (process.env.NEXT_PUBLIC_SENTRY_DSN) {
	const load = () =>
		import("./lib/sentry-browser").then(
			({ startSentry }) => startSentry(),
			// Offline or blocked: the next failure tries again.
			() => {},
		);
	const loadWhenIdle = () => {
		if ("requestIdleCallback" in window)
			window.requestIdleCallback(() => void load(), { timeout: 4000 });
		else setTimeout(() => void load(), 1500);
	};

	keepEarlyFailures(() => void load());
	if (document.readyState === "complete") loadWhenIdle();
	else window.addEventListener("load", loadWhenIdle, { once: true });
}
