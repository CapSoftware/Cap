import { execFile } from "node:child_process";
import { existsSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";
import { promisify } from "node:util";
import { normalizeServerUrl } from "./deeplink";

const execFileAsync = promisify(execFile);

const CAP_APP_CANDIDATES = [
	"/Applications/Cap.app",
	join(homedir(), "Applications", "Cap.app"),
];

export function findCapAppPath(
	candidates: string[] = CAP_APP_CANDIDATES,
): string | null {
	for (const candidate of candidates) {
		if (existsSync(candidate)) {
			return candidate;
		}
	}
	return null;
}

export function parseJxaDisplayName(stdout: string): string | null {
	const trimmed = stdout.trim();
	return trimmed.length > 0 ? trimmed : null;
}

interface SystemProfilerDisplay {
	_name?: unknown;
	spdisplays_main?: unknown;
}

interface SystemProfilerGpu {
	spdisplays_ndrvs?: unknown;
}

interface SystemProfilerOutput {
	SPDisplaysDataType?: unknown;
}

export function parseSystemProfilerPrimaryDisplay(
	stdout: string,
): string | null {
	let parsed: SystemProfilerOutput;
	try {
		parsed = JSON.parse(stdout) as SystemProfilerOutput;
	} catch {
		return null;
	}

	const gpus = Array.isArray(parsed.SPDisplaysDataType)
		? (parsed.SPDisplaysDataType as SystemProfilerGpu[])
		: [];

	let firstDisplayName: string | null = null;
	for (const gpu of gpus) {
		const displays = Array.isArray(gpu.spdisplays_ndrvs)
			? (gpu.spdisplays_ndrvs as SystemProfilerDisplay[])
			: [];
		for (const display of displays) {
			const name =
				typeof display._name === "string" ? display._name.trim() : "";
			if (!name) {
				continue;
			}
			if (!firstDisplayName) {
				firstDisplayName = name;
			}
			if (display.spdisplays_main === "spdisplays_yes") {
				return name;
			}
		}
	}

	return firstDisplayName;
}

/**
 * Resolves the primary macOS display name matching `NSScreen.mainScreen.localizedName`
 * (the exact string Cap Desktop matches in `crates/scap-targets/src/platform/macos.rs`).
 */
export async function detectPrimaryDisplayName(): Promise<string | null> {
	if (process.platform !== "darwin") {
		return null;
	}

	const jxaScript = [
		'ObjC.import("AppKit");',
		"const screens = $.NSScreen.screens;",
		"const main = $.NSScreen.mainScreen || (screens.count > 0 ? screens.objectAtIndex(0) : null);",
		'main ? ObjC.unwrap(main.localizedName) : "";',
	].join(" ");

	try {
		const { stdout } = await execFileAsync(
			"/usr/bin/osascript",
			["-l", "JavaScript", "-e", jxaScript],
			{ timeout: 3000 },
		);
		const name = parseJxaDisplayName(stdout);
		if (name) {
			return name;
		}
	} catch {
		// Fall back to system_profiler below.
	}

	try {
		const { stdout } = await execFileAsync(
			"/usr/sbin/system_profiler",
			["SPDisplaysDataType", "-json"],
			{ timeout: 5000 },
		);
		return parseSystemProfilerPrimaryDisplay(stdout);
	} catch {
		return null;
	}
}

export function isCapShareUrl(
	candidate: string,
	serverUrl?: string | null,
): boolean {
	const trimmed = candidate.trim();
	if (!trimmed) {
		return false;
	}
	try {
		const url = new URL(trimmed);
		if (url.protocol !== "https:" && url.protocol !== "http:") {
			return false;
		}
		const host = url.hostname.toLowerCase();
		if (host === "cap.link" || host.endsWith(".cap.link")) {
			return true;
		}
		const configuredHost = new URL(
			normalizeServerUrl(serverUrl),
		).hostname.toLowerCase();
		if (
			(host === configuredHost || host === "cap.so") &&
			/^\/s\/[^/]+/i.test(url.pathname)
		) {
			return true;
		}
		return false;
	} catch {
		return false;
	}
}
