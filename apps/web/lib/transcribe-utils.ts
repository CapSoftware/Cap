export interface AssemblyAIWord {
	text: string;
	start: number;
	end: number;
	confidence?: number;
}

export interface AssemblyAIResult {
	words?: readonly AssemblyAIWord[] | null;
}

export function formatTimestamp(milliseconds: number): string {
	const totalMilliseconds = Math.max(0, Math.round(milliseconds));
	const hours = Math.floor(totalMilliseconds / 3_600_000);
	const minutes = Math.floor((totalMilliseconds % 3_600_000) / 60_000);
	const seconds = Math.floor((totalMilliseconds % 60_000) / 1_000);
	const millis = totalMilliseconds % 1_000;

	return `${hours.toString().padStart(2, "0")}:${minutes
		.toString()
		.padStart(2, "0")}:${seconds.toString().padStart(2, "0")}.${millis
		.toString()
		.padStart(3, "0")}`;
}

export function formatToWebVTT(result: AssemblyAIResult): string {
	let output = "WEBVTT\n\n";
	let captionIndex = 1;
	const words = result.words;

	if (!words || words.length === 0) {
		return output;
	}

	let group: string[] = [];
	let startMs = words[0]?.start ?? 0;
	let start = formatTimestamp(startMs);
	let maxEnd = 0;
	let wordCount = 0;

	for (let i = 0; i < words.length; i++) {
		const word = words[i];
		if (!word) continue;

		group.push(word.text);
		maxEnd = Math.max(maxEnd, word.end);
		wordCount++;

		const nextWord = words[i + 1];
		const shouldBreak =
			/[,.!?;:]$/.test(word.text) ||
			(nextWord && nextWord.start - maxEnd > 500) ||
			wordCount === 8;

		if (shouldBreak) {
			const cueEnd = nextWord
				? Math.min(maxEnd, Math.max(startMs, nextWord.start))
				: maxEnd;
			const end = formatTimestamp(cueEnd);
			output += `${captionIndex}\n${start} --> ${end}\n${group.join(" ")}\n\n`;
			captionIndex++;
			group = [];
			if (nextWord) {
				startMs = nextWord.start;
				start = formatTimestamp(startMs);
			}
			maxEnd = 0;
			wordCount = 0;
		}
	}

	if (group.length > 0) {
		const end = formatTimestamp(maxEnd);
		output += `${captionIndex}\n${start} --> ${end}\n${group.join(" ")}\n\n`;
	}

	return output;
}
