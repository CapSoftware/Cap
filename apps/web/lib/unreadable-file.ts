import { isGoogleChromeBrowser } from "@/lib/chrome-extension";

// Firefox gives AbortError for a file that is gone.
const READ_ERRORS = [
	"NotReadableError",
	"NotFoundError",
	"AbortError",
] as const;

export type FileRead =
	| "ok"
	| "timeout"
	| "other"
	| (typeof READ_ERRORS)[number];

// A browser can hand over a file it can't read, or lose it after it was chosen.
export async function readFileStart(file: File): Promise<FileRead> {
	let timeout: ReturnType<typeof setTimeout> | undefined;
	try {
		return await Promise.race([
			file
				.slice(0, 16)
				.arrayBuffer()
				.then(() => "ok" as const),
			new Promise<"timeout">((resolve) => {
				timeout = setTimeout(resolve, 2_000, "timeout");
			}),
		]);
	} catch (error) {
		const name = error instanceof DOMException ? error.name : "";
		return READ_ERRORS.find((known) => known === name) ?? "other";
	} finally {
		clearTimeout(timeout);
	}
}

export const isUnreadable = (fileRead?: FileRead) =>
	READ_ERRORS.some((name) => name === fileRead);

export const isAndroid = () => /android/i.test(navigator.userAgent);

export function unreadableFileMessage() {
	if (!isAndroid())
		return "This video can't be read any more. Choose it again.";
	const browser = isGoogleChromeBrowser() ? "Chrome" : "Your browser";
	return `${browser} couldn't read this video from your phone. Choose it again from your files.`;
}
