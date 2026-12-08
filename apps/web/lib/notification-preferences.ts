export const isSlackFirstViewPaused = (
	notifications:
		| {
				pauseViews?: boolean;
				pauseAnonViews?: boolean;
				pauseSlackFirstView?: boolean;
		  }
		| null
		| undefined,
) =>
	notifications?.pauseSlackFirstView ??
	(notifications?.pauseViews === true ||
		notifications?.pauseAnonViews === true);
