export function demoRecordingArgs(windowId, project) {
	return [
		"record",
		"start",
		"--detach",
		"--no-automations",
		"--no-keyboard",
		"--window",
		String(windowId),
		"--fps",
		"60",
		"--path",
		project,
	];
}
