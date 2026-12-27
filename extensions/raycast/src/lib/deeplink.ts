export const CAP_DESKTOP_SCHEME = "cap-desktop";
export const DEFAULT_CAP_SERVER_URL = "https://cap.so";

export type RecordingMode = "instant" | "studio";

export type CameraDeviceOrModelId = { DeviceID: string } | { ModelID: string };

export type CaptureMode = { screen: string } | { window: string };

export interface StartRecordingDeepLinkInput {
	captureMode: CaptureMode;
	camera?: CameraDeviceOrModelId | null;
	micLabel?: string | null;
	captureSystemAudio?: boolean;
	mode?: RecordingMode;
}

export const SCREENSHOT_SLOTS = [
	"area",
	"window",
	"fullscreen",
	"previous",
	"all-in-one",
	"scrolling",
	"timer",
	"text",
	"history",
	"pin-last",
] as const;

export type ScreenshotSlot = (typeof SCREENSHOT_SLOTS)[number];

export const SETTINGS_PAGES = [
	"general",
	"quality",
	"hotkeys",
	"cli",
	"recordings",
	"screenshots",
	"annotate",
	"meetings",
	"automations",
	"transcription",
	"integrations",
	"license",
	"experimental",
	"feedback",
	"changelog",
] as const;

export type SettingsPage = (typeof SETTINGS_PAGES)[number];

const SCREENSHOT_SLOT_SET = new Set<string>(SCREENSHOT_SLOTS);
const SETTINGS_PAGE_SET = new Set<string>(SETTINGS_PAGES);

export function isScreenshotSlot(value: string): value is ScreenshotSlot {
	return SCREENSHOT_SLOT_SET.has(value);
}

export function isSettingsPage(value: string): value is SettingsPage {
	return SETTINGS_PAGE_SET.has(value);
}

function encodeActionUrl(payload: unknown): string {
	return `${CAP_DESKTOP_SCHEME}://action?value=${encodeURIComponent(JSON.stringify(payload))}`;
}

export function buildStartRecordingUrl(
	input: StartRecordingDeepLinkInput,
): string {
	const captureTarget =
		"screen" in input.captureMode
			? { screen: input.captureMode.screen.trim() }
			: { window: input.captureMode.window.trim() };

	const targetValue =
		"screen" in captureTarget ? captureTarget.screen : captureTarget.window;
	if (!targetValue) {
		throw new Error("A non-empty screen or window name is required.");
	}

	const micLabel =
		typeof input.micLabel === "string" && input.micLabel.trim().length > 0
			? input.micLabel
			: null;

	const payload = {
		start_recording: {
			capture_mode: captureTarget,
			camera: input.camera ?? null,
			mic_label: micLabel,
			capture_system_audio: Boolean(input.captureSystemAudio),
			mode: input.mode ?? "instant",
		},
	};

	return encodeActionUrl(payload);
}

export function buildStopRecordingUrl(): string {
	return encodeActionUrl("stop_recording");
}

export function buildOpenEditorUrl(projectPath: string): string {
	if (projectPath.trim().length === 0) {
		throw new Error("A non-empty recording project path is required.");
	}
	return encodeActionUrl({
		open_editor: {
			project_path: projectPath,
		},
	});
}

export function buildScreenshotUrl(slot: ScreenshotSlot): string {
	if (!isScreenshotSlot(slot)) {
		throw new Error(`Unsupported Cap screenshot slot: ${String(slot)}`);
	}
	return `${CAP_DESKTOP_SCHEME}://screenshot/${slot}`;
}

export function buildOpenSettingsUrl(page?: SettingsPage | string): string {
	const trimmed = page?.trim();
	if (!trimmed) {
		return `${CAP_DESKTOP_SCHEME}://settings`;
	}
	if (!isSettingsPage(trimmed)) {
		throw new Error(`Unsupported Cap settings page: ${trimmed}`);
	}
	return `${CAP_DESKTOP_SCHEME}://settings/${trimmed}`;
}

export function tryNormalizeServerUrl(rawUrl?: string | null): string | null {
	const candidate = rawUrl?.trim();
	if (!candidate) {
		return null;
	}
	try {
		const parsed = new URL(candidate);
		if (parsed.protocol !== "https:" && parsed.protocol !== "http:") {
			return null;
		}
		const cleanPath = parsed.pathname.replace(/\/+$/, "");
		return `${parsed.origin}${cleanPath}`;
	} catch {
		return null;
	}
}

export function normalizeServerUrl(rawUrl?: string | null): string {
	return tryNormalizeServerUrl(rawUrl) ?? DEFAULT_CAP_SERVER_URL;
}

export function buildDashboardUrl(serverUrl?: string | null): string {
	return `${normalizeServerUrl(serverUrl)}/dashboard`;
}
