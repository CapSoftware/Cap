const SIGNUP_TRACKING_WINDOW_MS = 7 * 24 * 60 * 60 * 1000;

const isRecord = (value: unknown): value is Record<string, unknown> =>
	typeof value === "object" && value !== null;

export function isSignupTrackingPending(user: {
	created_at: Date;
	preferences: unknown;
}) {
	const trackedEvents = isRecord(user.preferences)
		? user.preferences.trackedEvents
		: null;
	if (isRecord(trackedEvents) && trackedEvents.user_signed_up) return false;

	return Date.now() - user.created_at.getTime() <= SIGNUP_TRACKING_WINDOW_MS;
}
