import { decodeVttText, transcriptCues } from "@/lib/transcript-vtt";

export interface TranscriptEntry {
	id: number;
	timestamp: string;
	text: string;
	vttPayload?: string;
	startTime: number;
	endTime: number;
}

export const parseTranscriptVTT = (vttContent: string): TranscriptEntry[] => {
	const lines = vttContent.split("\n");
	const entries: TranscriptEntry[] = [];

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

	for (const cue of transcriptCues(lines)) {
		const payload = lines.slice(cue.start, cue.end).map((line) => line.trim());
		const joined = payload.join(" ");
		const text =
			joined.startsWith('"') && joined.endsWith('"')
				? joined.slice(1, -1)
				: joined;
		if (!text) continue;
		const start = parseTimestamp(cue.startTime);
		entries.push({
			id: cue.id,
			text: decodeVttText(text),
			...(/[<&]/.test(joined) && {
				vttPayload: payload.join("\n").replaceAll("-->", "--&gt;"),
			}),
			timestamp: start.timestamp,
			startTime: start.totalSeconds,
			endTime: parseTimestamp(cue.endTime).totalSeconds,
		});
	}

	return entries.sort((a, b) => a.startTime - b.startTime);
};
