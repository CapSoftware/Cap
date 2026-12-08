import { afterEach, describe, expect, it, vi } from "vitest";
import {
	copyPlainVideoLink,
	copyRichVideoLink,
} from "../../lib/video-share-clipboard";

const stubClipboard = () => {
	const clipboard = {
		write: vi.fn().mockResolvedValue(undefined),
		writeText: vi.fn().mockResolvedValue(undefined),
	};
	vi.stubGlobal("navigator", { clipboard });
	vi.stubGlobal(
		"ClipboardItem",
		class {
			constructor(readonly items: Record<string, Blob>) {}
		},
	);
	return clipboard;
};

afterEach(() => {
	vi.unstubAllGlobals();
});

describe("copyPlainVideoLink", () => {
	it("writes only the canonical URL as plain text", async () => {
		const clipboard = stubClipboard();
		await copyPlainVideoLink("https://cap.link/abc123?t=42");

		expect(clipboard.writeText).toHaveBeenCalledExactlyOnceWith(
			"https://cap.so/s/abc123?t=42",
		);
		expect(clipboard.write).not.toHaveBeenCalled();
	});

	it("rejects when the clipboard refuses", async () => {
		const clipboard = stubClipboard();
		clipboard.writeText.mockRejectedValue(new Error("denied"));

		await expect(copyPlainVideoLink("https://cap.so/s/abc123")).rejects.toThrow(
			"denied",
		);
	});
});

describe("copyRichVideoLink", () => {
	it("still writes the HTML card next to the plain URL", async () => {
		const clipboard = stubClipboard();
		await copyRichVideoLink({
			url: "https://cap.so/s/abc123",
			title: "Demo",
			previewImageUrl: "https://cap.so/api/video/preview?videoId=abc123",
		});

		expect(clipboard.write).toHaveBeenCalledOnce();
		const [item] = clipboard.write.mock.calls[0]?.[0] ?? [];
		expect(Object.keys(item.items).sort()).toEqual(["text/html", "text/plain"]);
		expect(clipboard.writeText).not.toHaveBeenCalled();
	});
});
