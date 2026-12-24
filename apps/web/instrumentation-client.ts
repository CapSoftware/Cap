// The Sentry SDK is about 35 KB gzipped and no page needs it to start, so it
// loads after the page has, or at once if something fails before then.
if (process.env.NEXT_PUBLIC_SENTRY_DSN) {
	const failures: (ErrorEvent | PromiseRejectionEvent)[] = [];
	let loading = false;

	const load = async () => {
		if (loading) return;
		loading = true;
		try {
			const { startSentry } = await import("./lib/sentry-browser");
			window.removeEventListener("error", keep);
			window.removeEventListener("unhandledrejection", keep);
			startSentry(failures);
		} catch {
			// Offline or blocked: the next failure tries again.
			loading = false;
		}
	};
	const keep = (event: ErrorEvent | PromiseRejectionEvent) => {
		if (failures.length < 20) failures.push(event);
		void load();
	};
	const loadWhenIdle = () => {
		if ("requestIdleCallback" in window)
			window.requestIdleCallback(() => void load(), { timeout: 4000 });
		else setTimeout(() => void load(), 1500);
	};

	window.addEventListener("error", keep);
	window.addEventListener("unhandledrejection", keep);
	if (document.readyState === "complete") loadWhenIdle();
	else window.addEventListener("load", loadWhenIdle, { once: true });
}

export {};
