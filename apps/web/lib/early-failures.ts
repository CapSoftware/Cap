type Failure = ErrorEvent | PromiseRejectionEvent;

let failures: Failure[] = [];
let onFailure = () => {};

const keep = (event: Failure) => {
	if (failures.length < 20) failures.push(event);
	onFailure();
};

/** Holds on to what fails before Sentry has loaded, and says so each time. */
export function keepEarlyFailures(listener: () => void) {
	onFailure = listener;
	window.addEventListener("error", keep);
	window.addEventListener("unhandledrejection", keep);
}

/** For Sentry, once it listens itself. */
export function takeEarlyFailures() {
	window.removeEventListener("error", keep);
	window.removeEventListener("unhandledrejection", keep);
	const taken = failures;
	failures = [];
	return taken;
}
