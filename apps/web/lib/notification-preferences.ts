type ViewNotificationPreferences = {
	pauseViews?: boolean;
	pauseAnonViews?: boolean;
	pauseSlackFirstView?: boolean;
} | null;

export const isSlackFirstViewPaused = (
	notifications: ViewNotificationPreferences | undefined,
) =>
	notifications?.pauseSlackFirstView ??
	(notifications?.pauseViews === true &&
		notifications?.pauseAnonViews === true);
