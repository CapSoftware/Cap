let controls = null;
let lost = false;
const heartbeat = new QTimer();

function report() {
	if (lost) return;
	if (
		controls !== null &&
		(!controls.excludeFromCapture ||
			!controls.keepAbove ||
			controls.minimized ||
			controls.hidden ||
			controls.resourceClass !== capAppId)
	) {
		lost = true;
		controls.opacity = 0;
	}
	callDBus(
		capBus,
		"/RecordingControls",
		"so.cap.RecordingControls",
		"Report",
		lost ? "lost" : controls === null ? "waiting" : "ready",
	);
}

function acquire(window) {
	if (
		lost ||
		controls !== null ||
		window.pid !== capPid ||
		window.resourceClass !== capAppId
	)
		return;
	controls = window;
	window.excludeFromCapture = true;
	window.keepAbove = true;
	window.skipTaskbar = true;
	window.skipPager = true;
	window.skipSwitcher = true;
	window.onAllDesktops = true;
	const bounds = workspace.clientArea(KWin.PlacementArea, window);
	window.frameGeometry = {
		x: Math.round(bounds.x + (bounds.width - window.width) / 2),
		y: Math.max(bounds.y, bounds.y + bounds.height - window.height - 16),
		width: window.width,
		height: window.height,
	};
	window.excludeFromCaptureChanged.connect(report);
	window.keepAboveChanged.connect(report);
	window.minimizedChanged.connect(report);
	window.hiddenChanged.connect(report);
	window.windowClassChanged.connect(report);
	report();
}

workspace.windowAdded.connect(acquire);
workspace.windowRemoved.connect((window) => {
	if (window === controls) {
		controls = null;
		lost = true;
		callDBus(
			capBus,
			"/RecordingControls",
			"so.cap.RecordingControls",
			"Report",
			"lost",
		);
	}
});

heartbeat.interval = 800;
heartbeat.timeout.connect(() => {
	callDBus(
		"org.freedesktop.DBus",
		"/org/freedesktop/DBus",
		"org.freedesktop.DBus",
		"NameHasOwner",
		capBus,
		(alive) => {
			if (alive) {
				report();
			} else {
				heartbeat.stop();
				callDBus(
					"org.kde.KWin",
					"/Scripting",
					"org.kde.kwin.Scripting",
					"unloadScript",
					capAppId,
				);
			}
		},
	);
});
heartbeat.start();
report();
