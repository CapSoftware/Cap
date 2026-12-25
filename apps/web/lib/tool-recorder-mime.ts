export const recordingError =
	"This browser couldn't record the video. Try another browser.";

const MP4_PREFERRED_MIME_TYPES = [
	"video/mp4;codecs=avc1.42E01E,mp4a.40.2",
	"video/mp4;codecs=avc1,mp4a.40.2",
	"video/mp4",
	"video/webm;codecs=vp9,opus",
	"video/webm;codecs=vp8,opus",
	"video/webm;codecs=vp9",
	"video/webm;codecs=vp8",
	"video/webm",
] as const;

const WEBM_PREFERRED_MIME_TYPES = [
	"video/webm;codecs=vp9,opus",
	"video/webm;codecs=vp8,opus",
	"video/webm;codecs=vp9",
	"video/webm;codecs=vp8",
	"video/webm",
	"video/mp4;codecs=avc1.42E01E,mp4a.40.2",
	"video/mp4;codecs=avc1,mp4a.40.2",
	"video/mp4",
] as const;

export function detectVideoInputMimeType(
	file: { name?: string; type?: string } | null | undefined,
): string {
	if (file?.type) return file.type;
	const extension = file?.name?.split(".").pop()?.toLowerCase();
	if (extension === "mp4") return "video/mp4";
	if (extension === "webm") return "video/webm";
	if (extension === "mov") return "video/quicktime";
	return "video/webm";
}

function hasExplicitAudioCodec(mimeType: string): boolean {
	const codecsMatch = mimeType.match(/codecs=([^;]+)/i);
	if (!codecsMatch?.[1]) return false;
	return codecsMatch[1]
		.split(",")
		.some((codec) => /^(opus|mp4a\b|aac\b)/i.test(codec.trim()));
}

// Avoid probing "video/mp4;codecs=opus" or appending a duplicate ",opus" to WebM.
function mimeTypeSupportsAudio(
	mimeType: string,
	isTypeSupported: (type: string) => boolean,
): boolean {
	if (hasExplicitAudioCodec(mimeType)) {
		return true;
	}
	if (mimeType.includes("codecs=")) {
		const audioCodec = mimeType.startsWith("video/mp4") ? "mp4a.40.2" : "opus";
		return isTypeSupported(`${mimeType},${audioCodec}`);
	}
	if (mimeType.startsWith("video/mp4")) {
		return (
			isTypeSupported(`${mimeType};codecs=avc1.42E01E,mp4a.40.2`) ||
			isTypeSupported(`${mimeType};codecs=mp4a.40.2`) ||
			isTypeSupported(mimeType)
		);
	}
	return (
		isTypeSupported(`${mimeType};codecs=opus`) || isTypeSupported(mimeType)
	);
}

export function selectToolRecorderConfig(
	inputFormat: string,
	hasAudio: boolean,
	isTypeSupported: (type: string) => boolean = (type) =>
		MediaRecorder.isTypeSupported(type),
): { selectedMimeType: string; includeAudio: boolean } {
	const candidates = inputFormat.includes("mp4")
		? MP4_PREFERRED_MIME_TYPES
		: WEBM_PREFERRED_MIME_TYPES;

	if (!hasAudio) {
		const selectedMimeType = candidates.find(
			(type) => !hasExplicitAudioCodec(type) && isTypeSupported(type),
		);
		return { selectedMimeType: selectedMimeType ?? "", includeAudio: false };
	}

	const selectedMimeType =
		candidates.find(
			(type) =>
				isTypeSupported(type) && mimeTypeSupportsAudio(type, isTypeSupported),
		) ??
		candidates.find((type) => isTypeSupported(type)) ??
		"";
	if (!selectedMimeType) {
		return { selectedMimeType: "", includeAudio: false };
	}

	return {
		selectedMimeType,
		includeAudio: mimeTypeSupportsAudio(selectedMimeType, isTypeSupported),
	};
}
