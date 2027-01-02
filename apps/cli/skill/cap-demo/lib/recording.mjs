import { execFileSync } from "node:child_process";

const safetyFlags = ["--no-automations", "--no-keyboard"];

// Probe the selected binary rather than assuming its version matches the skill.
export function requireDemoRecordingSupport(cap, exec = execFileSync) {
	const remedy = "Update Cap or set CAP_BIN to a compatible Cap CLI.";
	let help;
	try {
		help = exec(cap, ["record", "start", "--help"], {
			encoding: "utf8",
			stdio: ["ignore", "pipe", "pipe"],
			timeout: 10000,
		});
	} catch (cause) {
		throw new Error(`Could not check recording options for ${cap}. ${remedy}`, {
			cause,
		});
	}
	const options = new Set(
		Array.from(
			help.matchAll(/^[ \t]*(?:-\w,[ \t]+)?(--[\w-]+)(?=\s|$)/gm),
			([, option]) => option,
		),
	);
	const missing = safetyFlags.filter((flag) => !options.has(flag));
	if (missing.length) {
		throw new Error(
			`Missing recording options: ${missing.join(", ")}. ${remedy}`,
		);
	}
}

export function demoRecordingArgs(windowId, project) {
	return [
		"record",
		"start",
		"--detach",
		...safetyFlags,
		"--window",
		String(windowId),
		"--fps",
		"60",
		"--path",
		project,
	];
}
