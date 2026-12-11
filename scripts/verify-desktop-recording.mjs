import { setTimeout as sleep } from "node:timers/promises";

export async function verifyDesktopRecording(action, startAction, durationMs) {
	const start = JSON.parse(await action("start", JSON.stringify(startAction)));
	if (
		start?.confirmation !== "confirmed" ||
		typeof start.receipt !== "string" ||
		!start.receipt ||
		typeof start.project !== "string" ||
		!start.project.endsWith(".cap")
	) {
		throw new Error("No verified desktop recording start");
	}
	await sleep(durationMs);
	if ((await action("stop", start.receipt)) !== "confirmed\n") {
		throw new Error("No verified desktop recording stop");
	}
	return start.project;
}
