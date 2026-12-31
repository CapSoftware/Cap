import type { ExtensionSettings } from "./types";

function mergeFields<T extends object>(latest: T, original: T, draft: T): T {
	const next = { ...latest };
	for (const key of Object.keys(original) as Array<keyof T>) {
		if (original[key] !== draft[key]) next[key] = draft[key];
	}
	return next;
}

export function mergeOptionsDraft(
	latest: ExtensionSettings,
	original: ExtensionSettings,
	draft: ExtensionSettings,
): ExtensionSettings {
	const webcam = mergeFields(latest.webcam, original.webcam, draft.webcam);
	if (
		draft.webcam.enabled &&
		!original.webcam.enabled &&
		!latest.webcam.enabled &&
		!webcam.deviceId
	) {
		throw new Error(
			"Select a camera in the recorder before enabling the preview.",
		);
	}
	return {
		...latest,
		apiBaseUrl:
			draft.apiBaseUrl === original.apiBaseUrl
				? latest.apiBaseUrl
				: draft.apiBaseUrl,
		webcam,
		microphone: mergeFields(
			latest.microphone,
			original.microphone,
			draft.microphone,
		),
		systemAudio: mergeFields(
			latest.systemAudio,
			original.systemAudio,
			draft.systemAudio,
		),
		sounds: mergeFields(latest.sounds, original.sounds, draft.sounds),
		countdown: mergeFields(
			latest.countdown,
			original.countdown,
			draft.countdown,
		),
		microphoneWarning: mergeFields(
			latest.microphoneWarning,
			original.microphoneWarning,
			draft.microphoneWarning,
		),
	};
}
