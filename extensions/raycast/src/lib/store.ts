import { existsSync, readFileSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";
import {
	type CameraDeviceOrModelId,
	DEFAULT_CAP_SERVER_URL,
	normalizeServerUrl,
	type RecordingMode,
	tryNormalizeServerUrl,
} from "./deeplink";

export interface CapGeneralSettings {
	serverUrl: string;
	recordingsPath: string | null;
	previousRecordingsPaths: string[];
	disableAutoOpenLinks: boolean;
}

export interface CapRecordingDefaults {
	mode: RecordingMode;
	camera: CameraDeviceOrModelId | null;
	micLabel: string | null;
	captureSystemAudio: boolean;
}

export interface CapStoreSnapshot {
	appDataDir: string | null;
	general: CapGeneralSettings;
	recording: CapRecordingDefaults;
}

const CAP_BUNDLE_IDS = ["so.cap.desktop", "so.cap.desktop.dev"] as const;

export function getCandidateAppDataDirs(
	homeDir: string = homedir(),
	platform: NodeJS.Platform = process.platform,
	appDataEnv: string | undefined = process.env.APPDATA,
	xdgDataHome: string | undefined = process.env.XDG_DATA_HOME,
): string[] {
	if (platform === "darwin") {
		return CAP_BUNDLE_IDS.map((id) =>
			join(homeDir, "Library", "Application Support", id),
		);
	}
	if (platform === "win32") {
		const base = appDataEnv || homeDir;
		return CAP_BUNDLE_IDS.map((id) => join(base, id));
	}
	const base = xdgDataHome || join(homeDir, ".local", "share");
	return CAP_BUNDLE_IDS.map((id) => join(base, id));
}

export function resolveCapAppDataDir(
	candidateDirs: string[] = getCandidateAppDataDirs(),
): string | null {
	for (const dir of candidateDirs) {
		if (existsSync(join(dir, "store"))) {
			return dir;
		}
	}
	for (const dir of candidateDirs) {
		if (existsSync(dir)) {
			return dir;
		}
	}
	return null;
}

function asRecord(value: unknown): Record<string, unknown> | null {
	if (!value || typeof value !== "object" || Array.isArray(value)) {
		return null;
	}
	return value as Record<string, unknown>;
}

function readOptionalString(
	record: Record<string, unknown> | null,
	key: string,
): string | null {
	const value = record?.[key];
	if (typeof value !== "string") {
		return null;
	}
	const trimmed = value.trim();
	return trimmed.length > 0 ? trimmed : null;
}

function readExactOptionalString(
	record: Record<string, unknown> | null,
	key: string,
): string | null {
	const value = record?.[key];
	if (typeof value !== "string" || value.trim().length === 0) {
		return null;
	}
	return value;
}

function readExactStringArray(
	record: Record<string, unknown> | null,
	key: string,
): string[] {
	const value = record?.[key];
	if (!Array.isArray(value)) {
		return [];
	}
	return value.filter(
		(item): item is string =>
			typeof item === "string" && item.trim().length > 0,
	);
}

function parseCameraId(value: unknown): CameraDeviceOrModelId | null {
	const obj = asRecord(value);
	if (!obj) {
		return null;
	}
	const keys = Object.keys(obj);
	if (keys.length !== 1) {
		return null;
	}
	if (typeof obj.DeviceID === "string" && obj.DeviceID.trim().length > 0) {
		return { DeviceID: obj.DeviceID };
	}
	if (typeof obj.ModelID === "string" && obj.ModelID.trim().length > 0) {
		return { ModelID: obj.ModelID };
	}
	return null;
}

function parseRecordingMode(value: unknown): RecordingMode {
	return value === "studio" ? "studio" : "instant";
}

export function parseCapStoreJson(
	rawJson: string | null | undefined,
	appDataDir: string | null = null,
): CapStoreSnapshot {
	const defaults: CapStoreSnapshot = {
		appDataDir,
		general: {
			serverUrl: DEFAULT_CAP_SERVER_URL,
			recordingsPath: null,
			previousRecordingsPaths: [],
			disableAutoOpenLinks: false,
		},
		recording: {
			mode: "instant",
			camera: null,
			micLabel: null,
			captureSystemAudio: false,
		},
	};

	if (!rawJson) {
		return defaults;
	}

	let parsed: unknown;
	try {
		parsed = JSON.parse(rawJson);
	} catch {
		return defaults;
	}

	const root = asRecord(parsed);
	if (!root) {
		return defaults;
	}

	const general = asRecord(root.general_settings);
	const recording = asRecord(root.recording_settings);

	const micOff = recording?.microphoneOff === true;
	const micName = micOff ? null : readExactOptionalString(recording, "micName");

	return {
		appDataDir,
		general: {
			serverUrl: normalizeServerUrl(readOptionalString(general, "serverUrl")),
			recordingsPath: readExactOptionalString(general, "recordingsPath"),
			previousRecordingsPaths: readExactStringArray(
				general,
				"previousRecordingsPaths",
			),
			disableAutoOpenLinks: general?.disableAutoOpenLinks === true,
		},
		recording: {
			mode: parseRecordingMode(recording?.mode),
			camera: parseCameraId(recording?.cameraId),
			micLabel: micName,
			captureSystemAudio: recording?.systemAudio === true,
		},
	};
}

export function readCapStore(
	candidateDirs: string[] = getCandidateAppDataDirs(),
): CapStoreSnapshot {
	const appDataDir = resolveCapAppDataDir(candidateDirs);
	if (!appDataDir) {
		return parseCapStoreJson(null, null);
	}
	const storePath = join(appDataDir, "store");
	if (!existsSync(storePath)) {
		return parseCapStoreJson(null, appDataDir);
	}
	try {
		const raw = readFileSync(storePath, "utf8");
		return parseCapStoreJson(raw, appDataDir);
	} catch {
		return parseCapStoreJson(null, appDataDir);
	}
}

export function getKnownRecordingsDirs(store: CapStoreSnapshot): string[] {
	const dirs: string[] = [];
	const seen = new Set<string>();

	const push = (dir: string | null | undefined) => {
		if (!dir || dir.trim().length === 0 || seen.has(dir)) {
			return;
		}
		seen.add(dir);
		dirs.push(dir);
	};

	push(store.general.recordingsPath);
	if (store.appDataDir) {
		push(join(store.appDataDir, "recordings"));
	}
	for (const prev of store.general.previousRecordingsPaths) {
		push(prev);
	}

	return dirs;
}

export function resolveEffectiveRecordingMode(
	storeMode: RecordingMode,
	preferenceMode?: string | null,
	argumentMode?: string | null,
): RecordingMode {
	if (argumentMode === "instant" || argumentMode === "studio") {
		return argumentMode;
	}
	if (preferenceMode === "instant" || preferenceMode === "studio") {
		return preferenceMode;
	}
	return storeMode;
}

export function resolveEffectiveServerUrl(
	storeServerUrl: string,
	preferenceServerUrl?: string | null,
): string {
	return (
		tryNormalizeServerUrl(preferenceServerUrl) ??
		normalizeServerUrl(storeServerUrl)
	);
}
