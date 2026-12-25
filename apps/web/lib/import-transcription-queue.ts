export const IMPORT_TRANSCRIPTION_LIMIT = 10;
export const IMPORT_TRANSCRIPTION_MAX_WAIT_MS = 12 * 60 * 60 * 1000;

/** Servers stamp the queue time themselves, so the order is final only once
 * slightly late stamps have arrived. */
export const IMPORT_TRANSCRIPTION_SETTLE_SECONDS = 3;

export function importTranscriptionWaitSeconds(ahead: number | null) {
	if (ahead === null) return 60;
	return Math.min(Math.max(ahead - IMPORT_TRANSCRIPTION_LIMIT + 1, 5), 120);
}
