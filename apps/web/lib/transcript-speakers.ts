export const MAX_SPEAKER_NAME_LENGTH = 64;
const SPEAKER_ID_PATTERN = /^[A-Za-z0-9_-]{1,16}$/;

export type TranscriptSpeakerTurn = {
	speaker: string;
	startMs: number;
	endMs: number;
};

export type TranscriptSpeakers = {
	speakers: string[];
	turns: TranscriptSpeakerTurn[];
	names: Record<string, string>;
};

type SpeakerWord = {
	speaker: string | null;
	startMs: number;
	endMs: number;
};

type TimedEntry = {
	startTime: number;
	endTime: number;
};

export function isSpeakerId(value: unknown): value is string {
	return typeof value === "string" && SPEAKER_ID_PATTERN.test(value);
}

export function getSpeakerOrder(words: readonly SpeakerWord[]) {
	const speakers: string[] = [];
	const seen = new Set<string>();
	for (const word of words) {
		if (word.speaker === null || seen.has(word.speaker)) continue;
		seen.add(word.speaker);
		speakers.push(word.speaker);
	}
	return speakers;
}

export function getSpeakerTurns(
	words: readonly SpeakerWord[],
): TranscriptSpeakerTurn[] {
	const turns: TranscriptSpeakerTurn[] = [];
	let previousSpeaker: string | null = null;

	for (const word of words) {
		if (word.speaker === null) {
			previousSpeaker = null;
			continue;
		}

		const current = turns.at(-1);
		if (current && previousSpeaker === word.speaker) {
			current.endMs = Math.max(current.endMs, word.endMs);
		} else {
			turns.push({
				speaker: word.speaker,
				startMs: word.startMs,
				endMs: word.endMs,
			});
		}
		previousSpeaker = word.speaker;
	}

	return turns;
}

export function sanitizeSpeakerName(value: string) {
	return value
		.replace(/\s+/g, " ")
		.trim()
		.slice(0, MAX_SPEAKER_NAME_LENGTH)
		.trim();
}

export function parseSpeakerNames(value: unknown): Record<string, string> {
	if (typeof value !== "object" || value === null || Array.isArray(value)) {
		return {};
	}

	const names: Record<string, string> = {};
	for (const [speaker, name] of Object.entries(value)) {
		if (!isSpeakerId(speaker) || typeof name !== "string") continue;
		const sanitized = sanitizeSpeakerName(name);
		if (sanitized) names[speaker] = sanitized;
	}
	return names;
}

export type StoredSpeakerNames = {
	transcript: string;
	names: Record<string, string>;
};

/**
 * Speaker IDs are only meaningful for the transcription pass that produced
 * them; a retranscription can hand "A" to a different person. Names are
 * therefore stored with the fingerprint of the transcript they were made for
 * and ignored once a different transcript replaces it.
 */
export function getSpeakerNamesForTranscript(
	stored: unknown,
	transcriptFingerprint: string,
): Record<string, string> {
	if (typeof stored !== "object" || stored === null) return {};
	const { transcript, names } = stored as Partial<StoredSpeakerNames>;
	return transcript === transcriptFingerprint ? parseSpeakerNames(names) : {};
}

export function setSpeakerName(
	names: Record<string, string>,
	speaker: string,
	name: string,
): Record<string, string> {
	const next = { ...names };
	const sanitized = sanitizeSpeakerName(name);
	if (sanitized) {
		next[speaker] = sanitized;
	} else {
		delete next[speaker];
	}
	return next;
}

export function getSpeakerLabel(
	speaker: string | null,
	speakers: readonly string[],
	names: Readonly<Record<string, string>>,
) {
	if (speaker === null) return "Unknown speaker";
	const name = names[speaker];
	if (name) return name;
	const index = speakers.indexOf(speaker);
	return index >= 0 ? `Speaker ${index + 1}` : "Unknown speaker";
}

export function hasMultipleSpeakers(
	speakers: TranscriptSpeakers | null | undefined,
): speakers is TranscriptSpeakers {
	return Boolean(speakers && speakers.speakers.length > 1);
}

/**
 * Caption cues carry no speaker of their own, so each cue takes the speaker
 * whose turns overlap it the most. Cues are split at speaker changes when the
 * VTT is generated, so in practice one speaker covers the whole cue.
 */
export function assignSpeakersToEntries(
	entries: readonly TimedEntry[],
	turns: readonly TranscriptSpeakerTurn[],
): (string | null)[] {
	let firstTurn = 0;

	return entries.map((entry) => {
		const startMs = entry.startTime * 1000;
		const endMs = Math.max(entry.endTime * 1000, startMs);

		while (firstTurn < turns.length && (turns[firstTurn]?.endMs ?? 0) < startMs)
			firstTurn++;

		const overlapBySpeaker = new Map<string, number>();
		for (let index = firstTurn; index < turns.length; index++) {
			const turn = turns[index];
			if (!turn || turn.startMs > endMs) break;
			const overlap =
				Math.min(turn.endMs, endMs) - Math.max(turn.startMs, startMs);
			if (overlap < 0) continue;
			overlapBySpeaker.set(
				turn.speaker,
				(overlapBySpeaker.get(turn.speaker) ?? 0) + overlap,
			);
		}

		let best: string | null = null;
		let bestOverlap = -1;
		for (const [speaker, overlap] of overlapBySpeaker) {
			if (overlap > bestOverlap) {
				best = speaker;
				bestOverlap = overlap;
			}
		}
		return best;
	});
}
