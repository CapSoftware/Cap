import * as Sentry from "@sentry/nextjs";

type EarlyFailure = ErrorEvent | PromiseRejectionEvent;

let started = false;

export function startSentry(earlyFailures: EarlyFailure[] = []) {
	const dsn = process.env.NEXT_PUBLIC_SENTRY_DSN;
	if (!dsn || started) return;
	started = true;

	Sentry.init({
		dsn,
		sendDefaultPii: false,
		tracesSampleRate: 0,
		replaysSessionSampleRate: 0,
		replaysOnErrorSampleRate: 0,
		maxBreadcrumbs: 30,
		denyUrls: [/^(?:chrome|moz|safari(?:-web)?)-extension:\/\//i],
		integrations: (integrations) =>
			integrations.filter(
				({ name }) => name !== "BrowserTracing" && name !== "BrowserSession",
			),
	});

	// Sentry listens through these two handlers, so a failure from before it
	// loaded takes the same path, filters included.
	for (const failure of earlyFailures) {
		if ("reason" in failure) window.onunhandledrejection?.(failure);
		else
			window.onerror?.(
				failure.message,
				failure.filename,
				failure.lineno,
				failure.colno,
				failure.error,
			);
	}
}

type Context = Parameters<typeof Sentry.captureException>[1];

/** `captureException` for browser code: works before the deferred start, too. */
export function reportError(error: unknown, context?: Context) {
	startSentry();
	Sentry.captureException(error, context);
}
