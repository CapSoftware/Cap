import { cueTiming } from "@/lib/transcript-vtt";

export interface TranscriptEntry {
	id: number;
	timestamp: string;
	text: string;
	startTime: number;
	endTime: number;
}

export const parseTranscriptVTT = (vttContent: string): TranscriptEntry[] => {
	const lines = vttContent.split("\n");
	const entries: TranscriptEntry[] = [];
	let currentEntry: Partial<TranscriptEntry & { startTime: number }> = {};
	let currentId = 0;
	let textLines: string[] = [];

	const parseTimestamp = (value: string) => {
		const parts = value.replace(",", ".").split(":");
		const [hours, minutes, seconds] =
			parts.length === 2 ? ["00", ...parts] : parts;
		const whole = value.split(/[.,]/)[0] ?? value;
		return {
			timestamp:
				parts.length === 2 || Number(hours) > 0
					? whole
					: whole.slice(whole.indexOf(":") + 1),
			totalSeconds:
				Number(hours) * 3600 + Number(minutes) * 60 + Number(seconds),
		};
	};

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
			(!currentEntry.timestamp || cueTiming.test(lines[i + 1]?.trim() ?? ""))
		) {
			flushEntry();
			currentId = parseInt(trimmedLine, 10);
			continue;
		}

		const timing = cueTiming.exec(trimmedLine);
		if (timing?.[1] && timing[2]) {
			flushEntry();
			const start = parseTimestamp(timing[1]);
			currentEntry = {
				id: currentId,
				timestamp: start.timestamp,
				startTime: start.totalSeconds,
				endTime: parseTimestamp(timing[2]).totalSeconds,
			};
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
