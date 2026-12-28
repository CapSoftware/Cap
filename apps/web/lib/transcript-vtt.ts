export const cueTiming =
	/^(\d+:\d+:\d+(?:[.,]\d+)?|\d{2}:\d{2}[.,]\d{3})\s*-->\s*(\d+:\d+:\d+(?:[.,]\d+)?|\d{2}:\d{2}[.,]\d{3})(?:\s+.*)?$/;

export function normalizeTranscriptCueText(text: string): string {
	return text.replace(/\s+/g, " ").trim();
}

export function updateVttEntryText(
	vttContent: string,
	entryId: number,
	newText: string,
): { content: string; updated: boolean } {
	const normalizedText = normalizeTranscriptCueText(newText);
	const lines = vttContent.split(/\r?\n/);
	for (let index = 0; index < lines.length - 1; index++) {
		const id = lines[index]?.trim() ?? "";
		if (
			!/^\d+$/.test(id) ||
			Number(id) !== entryId ||
			!cueTiming.test(lines[index + 1]?.trim() ?? "")
		)
			continue;
		const start = index + 2;
		let end = start;
		while (end < lines.length) {
			const line = lines[end]?.trim();
			if (
				!line ||
				cueTiming.test(line) ||
				(/^\d+$/.test(line) && cueTiming.test(lines[end + 1]?.trim() ?? ""))
			)
				break;
			end++;
		}
		lines.splice(start, end - start, normalizedText);
		return { content: lines.join("\n"), updated: true };
	}
	return { content: vttContent, updated: false };
}
