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
	let groupStart = words[0]?.start ?? 0;
	let groupEnd = 0;
	let breakPending = false;

	for (let i = 0; i < words.length; i++) {
		const word = words[i];
		if (!word) continue;

		group.push(word.text);
		groupEnd = Math.max(groupEnd, word.end);

		const nextWord = words[i + 1];
		breakPending ||=
			/[,.!?;:]$/.test(word.text) ||
			group.length >= 8 ||
			(nextWord !== undefined && nextWord.start - groupEnd > 500);
		// A cue ends when the next one starts, so a break waits while that would
		// hide a word nobody has seen yet or one that outlasts the next word.
		const shouldBreak =
			!nextWord ||
			(breakPending && nextWord.start > word.start && nextWord.end >= groupEnd);

		if (shouldBreak) {
			const start = formatTimestamp(groupStart);
			const end = formatTimestamp(
				Math.min(groupEnd, nextWord?.start ?? groupEnd),
			);
			output += `${captionIndex}\n${start} --> ${end}\n${group.join(" ")}\n\n`;
			captionIndex++;
			group = [];
			groupStart = nextWord?.start ?? groupStart;
			groupEnd = 0;
			breakPending = false;
		}
	}

	return output;
}
