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

/**
 * Builds a `cap-desktop://action?value=...` URL matching `DeepLinkAction::StartRecording`
 * in `apps/desktop-gpui/src/deeplink.rs`.
 */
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

	const payload = {
		start_recording: {
			capture_mode: captureTarget,
			camera: input.camera ?? null,
			mic_label: input.micLabel?.trim() || null,
			capture_system_audio: Boolean(input.captureSystemAudio),
			mode: input.mode ?? "instant",
		},
	};

	return encodeActionUrl(payload);
}

/**
 * Builds the `DeepLinkAction::StopRecording` URL (`cap-desktop://action?value=%22stop_recording%22`).
 */
export function buildStopRecordingUrl(): string {
	return encodeActionUrl("stop_recording");
}

/**
 * Builds the `DeepLinkAction::OpenEditor` URL for a local `.cap` project path.
 */
export function buildOpenEditorUrl(projectPath: string): string {
	const trimmed = projectPath.trim();
	if (!trimmed) {
		throw new Error("A non-empty recording project path is required.");
	}
	return encodeActionUrl({
		open_editor: {
			project_path: trimmed,
		},
	});
}

/**
 * Builds a `cap-desktop://screenshot/<slot>` URL matching `SCREENSHOT_URL_ACTIONS`
 * in `apps/desktop-gpui/src/deeplink.rs`.
 */
export function buildScreenshotUrl(slot: ScreenshotSlot): string {
	if (!isScreenshotSlot(slot)) {
		throw new Error(`Unsupported Cap screenshot slot: ${String(slot)}`);
	}
	return `${CAP_DESKTOP_SCHEME}://screenshot/${slot}`;
}

/**
 * Builds a `cap-desktop://settings` or `cap-desktop://settings/<page>` URL matching
 * `url_commands::parse_settings` and `settings_window::Page::slug`.
 */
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

/**
 * Normalizes a Cap server base URL and returns its `/dashboard` destination,
 * matching `apps/desktop-gpui/src/menus.rs` (`{serverUrl}/dashboard`).
 */
export function normalizeServerUrl(rawUrl?: string | null): string {
	const candidate = rawUrl?.trim();
	if (!candidate) {
		return DEFAULT_CAP_SERVER_URL;
	}
	try {
		const parsed = new URL(candidate);
		if (parsed.protocol !== "https:" && parsed.protocol !== "http:") {
			return DEFAULT_CAP_SERVER_URL;
		}
		return candidate.replace(/\/+$/, "");
	} catch {
		return DEFAULT_CAP_SERVER_URL;
	}
}

export function buildDashboardUrl(serverUrl?: string | null): string {
	return `${normalizeServerUrl(serverUrl)}/dashboard`;
}
