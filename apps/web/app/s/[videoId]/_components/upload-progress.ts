/**
 * Pure upload-progress state helpers, split from `ProgressCircle.tsx` so the
 * players can reason about upload state without importing `useUploadProgress`
 * — whose RPC client drags the whole Effect runtime into the bundle. Only
 * `UploadProgressTracker` (mounted while an upload is actually live) pays for
 * that chunk.
 */

export type UploadProgress =
	| { status: "fetching" }
	| {
			status: "uploading";
			lastUpdated: Date;
			progress: number;
	  }
	| {
			status: "processing";
			lastUpdated: Date;
			progress: number;
			message: string | null;
	  }
	| {
			status: "generating_thumbnail";
			lastUpdated: Date;
			progress: number;
	  }
	| {
			status: "error";
			lastUpdated: Date;
			errorMessage: string | null;
			errorKind?:
				| "source-unavailable"
				| "retryable"
				| "upgrade-required"
				| null;
			hasRawFallback: boolean;
	  }
	| {
			status: "failed";
			lastUpdated: Date;
	  };

/**
 * Identifies an upload state by value. `useUploadProgress` builds a new object
 * on every render, so anything that stores it has to compare this instead.
 */
export function uploadProgressKey(progress: UploadProgress | null): string {
	if (!progress) return "none";
	return JSON.stringify(progress, (_key, value: unknown) =>
		value instanceof Date ? value.getTime() : value,
	);
}

export function shouldDeferPlaybackSource(
	uploadProgress: UploadProgress | null,
): boolean {
	return (
		uploadProgress?.status === "fetching" ||
		uploadProgress?.status === "uploading"
	);
}

export function isRecordingUpload(
	uploadProgress: UploadProgress | null,
	recordingStopped: boolean,
): boolean {
	return !recordingStopped && uploadProgress?.status === "uploading";
}

export function hasUnplayableRecordingSource(
	uploadProgress: UploadProgress | null,
): boolean {
	return (
		uploadProgress?.status === "error" &&
		(uploadProgress.errorKind === "source-unavailable" ||
			/^source-(?:incomplete|invalid|missing):/i.test(
				uploadProgress.errorMessage ?? "",
			))
	);
}

export function shouldReloadPlaybackAfterUploadCompletes(
	previousUploadProgress: UploadProgress | null,
	uploadProgress: UploadProgress | null,
	options: { includeFetching?: boolean } = {},
): boolean {
	return (
		previousUploadProgress !== null &&
		(options.includeFetching || previousUploadProgress.status !== "fetching") &&
		uploadProgress === null
	);
}

export function canRetryFailedProcessing(
	uploadProgress: UploadProgress | null,
	canRetryProcessing: boolean,
): boolean {
	return (
		canRetryProcessing &&
		uploadProgress?.status === "error" &&
		uploadProgress.errorKind !== "upgrade-required"
	);
}

export function getUploadFailureMessage(
	uploadProgress: UploadProgress | null,
	canRetryProcessing: boolean,
): string {
	if (uploadProgress?.status === "error") {
		if (uploadProgress.errorKind === "upgrade-required") {
			return canRetryProcessing
				? "Recording exceeds the free plan duration limit. Upgrade to Cap Pro to upload longer recordings."
				: "This recording exceeds the free plan duration limit.";
		}
		if (canRetryFailedProcessing(uploadProgress, canRetryProcessing)) {
			return uploadProgress.errorMessage || "Processing failed.";
		}

		return (
			uploadProgress.errorMessage ||
			"Processing failed. Ask the owner to retry processing or re-upload the recording."
		);
	}

	return "Upload stalled before processing finished. Re-upload the recording to continue.";
}

export const SECOND = 1000;
export const MINUTE = 60 * SECOND;
export const HOUR = 60 * 60 * SECOND;
export const DAY = 24 * HOUR;
// Failed uploads still poll because a source-blocked desktop recording reports
// "error" until the server retries it and it flips back to "processing".
export function getUploadProgressRefetchInterval(
	progress: { phase: string; updatedAt: Date },
	now: number,
): number {
	if (progress.phase === "error") return MINUTE;
	const timeSinceUpdate = now - progress.updatedAt.getTime();
	if (timeSinceUpdate > DAY) return 30 * SECOND;
	if (timeSinceUpdate > HOUR) return 15 * SECOND;
	if (timeSinceUpdate > 5 * MINUTE) return 5 * SECOND;
	return SECOND;
}

const STALE_PROCESSING_START_MS = 90 * SECOND;
const STALE_PROCESSING_PROGRESS_MS = 10 * MINUTE;
const STALE_THUMBNAIL_MS = 5 * MINUTE;

export function getStalledProcessingMessage(input: {
	phase:
		| "uploading"
		| "processing"
		| "generating_thumbnail"
		| "complete"
		| "error";
	updatedAt: Date;
	processingProgress: number;
	automaticRetry?: boolean;
}): string | null {
	if (input.automaticRetry) return null;
	const ageMs = Date.now() - input.updatedAt.getTime();

	if (input.phase === "processing") {
		if (input.processingProgress === 0 && ageMs > STALE_PROCESSING_START_MS) {
			return "Video processing did not start. Retry processing.";
		}

		if (ageMs > STALE_PROCESSING_PROGRESS_MS) {
			return "Video processing stalled. Retry processing.";
		}
	}

	if (input.phase === "generating_thumbnail" && ageMs > STALE_THUMBNAIL_MS) {
		return "Video finishing stalled. Retry processing.";
	}

	if (input.phase === "complete" && ageMs > STALE_THUMBNAIL_MS) {
		return "Video finishing stalled. Retry processing.";
	}

	return null;
}
