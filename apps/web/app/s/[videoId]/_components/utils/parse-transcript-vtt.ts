export interface TranscriptEntry {
	id: number;
	timestamp: string;
	text: string;
	startTime: number;
	endTime: number;
}

export function isSameTranscriptCue(a: TranscriptEntry, b: TranscriptEntry) {
	return (
		a.id === b.id &&
		a.startTime === b.startTime &&
		a.endTime === b.endTime &&
		a.text === b.text
	);
}

export const parseTranscriptVTT = (vttContent: string): TranscriptEntry[] => {
	const lines = vttContent.split("\n");
	const entries: TranscriptEntry[] = [];
	let currentEntry: Partial<TranscriptEntry & { startTime: number }> = {};
	let currentId = 0;
	let textLines: string[] = [];

	const timeToSeconds = (timeStr: string): number | null => {
		const parts = timeStr.split(":");
		if (parts.length !== 3) return null;

		const [hoursStr, minutesStr, secondsStr] = parts;
		if (!hoursStr || !minutesStr || !secondsStr) return null;

		const hours = parseInt(hoursStr, 10);
		const minutes = parseInt(minutesStr, 10);
		const seconds = parseInt(secondsStr, 10);

		if (Number.isNaN(hours) || Number.isNaN(minutes) || Number.isNaN(seconds))
			return null;

		return hours * 3600 + minutes * 60 + seconds;
	};

	const parseTimestamp = (
		timestamp: string,
	): { mm_ss: string; totalSeconds: number } | null => {
		const parts = timestamp.split(":");
		if (parts.length !== 3) return null;

		const [hoursStr, minutesStr, secondsWithMs] = parts;
		if (!hoursStr || !minutesStr || !secondsWithMs) return null;

		const secondsPart = secondsWithMs.split(".")[0];
		if (!secondsPart) return null;

		const totalSeconds = timeToSeconds(
			`${hoursStr}:${minutesStr}:${secondsPart}`,
		);
		if (totalSeconds === null) return null;

		const fractionPart = secondsWithMs.split(".")[1];
		const fraction = fractionPart ? Number(`0.${fractionPart}`) : 0;

		return {
			mm_ss:
				Number(hoursStr) > 0
					? `${hoursStr}:${minutesStr}:${secondsPart}`
					: `${minutesStr}:${secondsPart}`,
			totalSeconds: totalSeconds + (Number.isFinite(fraction) ? fraction : 0),
		};
	};

	const isTimingLine = (line: string) =>
		/^\d+:\d+:\d+(?:[.,]\d+)?\s*-->\s*\d+:\d+:\d+(?:[.,]\d+)?(?:\s+.*)?$/.test(
			line,
		);

	const flushEntry = () => {
		if (
			currentEntry.id !== undefined &&
			currentEntry.timestamp &&
			currentEntry.startTime !== undefined &&
			textLines.length > 0
		) {
			const joined = textLines.join(" ");
			const text =
				joined.startsWith('"') && joined.endsWith('"')
					? joined.slice(1, -1)
					: joined;
			if (text) entries.push({ ...currentEntry, text } as TranscriptEntry);
		}
		currentEntry = {};
		textLines = [];
	};

	for (let i = 0; i < lines.length; i++) {
		const line = lines[i];
		if (!line?.trim()) {
			flushEntry();
			continue;
		}

		const trimmedLine = line.trim();

		if (trimmedLine === "WEBVTT") continue;

		if (
			/^\d+$/.test(trimmedLine) &&
			(!currentEntry.timestamp || isTimingLine(lines[i + 1]?.trim() ?? ""))
		) {
			flushEntry();
			currentId = parseInt(trimmedLine, 10);
			continue;
		}

		if (isTimingLine(trimmedLine)) {
			flushEntry();
			const [startTimeStr, endTimeStr] = trimmedLine.split(" --> ");
			if (!startTimeStr || !endTimeStr) continue;

			const startTimestamp = parseTimestamp(startTimeStr);
			const endTimestamp = parseTimestamp(endTimeStr);
			if (startTimestamp) {
				currentEntry = {
					id: currentId,
					timestamp: startTimestamp.mm_ss,
					startTime: startTimestamp.totalSeconds,
					endTime: endTimestamp?.totalSeconds ?? startTimestamp.totalSeconds,
				};
			}
			continue;
		}

		if (currentEntry.timestamp) {
			textLines.push(trimmedLine);
		}
	}
	flushEntry();

	const sortedEntries = entries.sort((a, b) => a.startTime - b.startTime);
	return sortedEntries;
};
