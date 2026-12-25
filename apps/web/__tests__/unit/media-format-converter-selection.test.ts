// @vitest-environment jsdom

import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MediaFormatConverter } from "@/components/tools/MediaFormatConverter";
import { convertMp4ToWebm, convertVideoToMp4 } from "@/lib/media-converters";

vi.mock("@cap/ui", () => ({
	Button: ({ children, ...props }: React.ComponentProps<"button">) =>
		createElement("button", { type: "button", ...props }, children),
}));
vi.mock("next/link", () => ({
	default: ({ children, ...props }: React.ComponentProps<"a">) =>
		createElement("a", props, children),
}));
vi.mock("next/navigation", () => ({
	usePathname: () => "/tools/convert/mp4-to-webm",
	useRouter: () => ({ push: vi.fn() }),
}));
vi.mock("@/app/utils/analytics", () => ({ trackEvent: vi.fn() }));
vi.mock("@/lib/media-converters", async (importOriginal) => ({
	...(await importOriginal<typeof import("@/lib/media-converters")>()),
	convertMp4ToWebm: vi.fn(),
	convertVideoToMp4: vi.fn(),
}));

describe("media converter file selection", () => {
	let container: HTMLDivElement;
	let root: Root;

	beforeEach(async () => {
		vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
		vi.stubGlobal("MediaRecorder", { isTypeSupported: () => true });
		container = document.createElement("div");
		document.body.append(container);
		root = createRoot(container);
	});

	const render = async (initialConversionPath = "mp4-to-webm") => {
		await act(async () =>
			root.render(
				createElement(MediaFormatConverter, {
					initialConversionPath,
				}),
			),
		);
	};

	afterEach(async () => {
		await act(async () => root.unmount());
		container.remove();
		vi.unstubAllGlobals();
		vi.restoreAllMocks();
	});

	const selectFile = async (container: HTMLElement, file: File) => {
		const input = container.querySelector("input[type=file]");
		if (!(input instanceof HTMLInputElement)) throw new Error("Missing input");
		Object.defineProperty(input, "files", {
			configurable: true,
			value: [file],
		});
		await act(async () =>
			input.dispatchEvent(new Event("change", { bubbles: true })),
		);
	};

	it("uses the checked MP4 path for silent WebM recordings on Firefox", async () => {
		vi.spyOn(navigator, "userAgent", "get").mockReturnValue("Firefox");
		vi.stubGlobal(
			"URL",
			class extends URL {
				static createObjectURL = () => "blob:movie";
				static revokeObjectURL = vi.fn();
			},
		);
		vi.mocked(convertVideoToMp4).mockResolvedValueOnce(
			new Blob(["movie"], { type: "video/mp4" }),
		);
		await render("webm-to-mp4");
		const film = new File(["picture"], "silent.webm", { type: "video/webm" });
		await selectFile(container, film);
		const convert = [...container.querySelectorAll("button")].find((button) =>
			button.textContent?.includes("Convert to MP4"),
		);
		await act(async () => convert?.click());
		expect(convertVideoToMp4).toHaveBeenCalledWith(
			film,
			expect.objectContaining({ signal: expect.any(AbortSignal) }),
		);
		expect(container.textContent).toContain("Download MP4");
		expect(container.textContent).not.toContain("Firefox Compatibility Notice");
	});

	it.each([
		["invalid type", new File(["wrong"], "notes.txt", { type: "text/plain" })],
		["oversized", new File(["x"], "huge.mp4", { type: "video/mp4" })],
	])(
		"clears the previous video after an %s replacement",
		async (reason, replacement) => {
			if (reason === "oversized") {
				Object.defineProperty(replacement, "size", {
					value: 500 * 1024 * 1024 + 1,
				});
			}
			await render();
			await selectFile(
				container,
				new File(["video"], "first.mp4", { type: "video/mp4" }),
			);
			expect(container.textContent).toContain("first.mp4");
			await selectFile(container, replacement);
			expect(container.textContent).not.toContain("first.mp4");
			expect(container.textContent).not.toContain("Convert to WEBM");
		},
	);

	it("keeps the active file when an invalid replacement is dropped during conversion", async () => {
		const finishConversion = Promise.withResolvers<Blob>();
		vi.mocked(convertMp4ToWebm).mockReturnValueOnce(finishConversion.promise);
		vi.stubGlobal(
			"URL",
			class extends URL {
				static createObjectURL = vi.fn(() => "blob:converted");
				static revokeObjectURL = vi.fn();
			},
		);

		await render();
		await selectFile(
			container,
			new File(["video"], "first.mp4", { type: "video/mp4" }),
		);
		const convertButton = [...container.querySelectorAll("button")].find(
			(button) => button.textContent?.includes("Convert to WEBM"),
		);
		await act(async () => {
			convertButton?.click();
		});
		expect(container.textContent).toContain("Converting...");

		const dropZone = container.querySelector("[class*='border-dashed']");
		if (!dropZone) throw new Error("Missing drop zone");
		const drop = new Event("drop", { bubbles: true });
		Object.defineProperty(drop, "dataTransfer", {
			value: {
				files: [new File(["wrong"], "notes.txt", { type: "text/plain" })],
			},
		});
		await act(async () => dropZone.dispatchEvent(drop));
		await act(async () =>
			finishConversion.resolve(new Blob(["converted"], { type: "video/webm" })),
		);

		expect(container.textContent).toContain("first.mp4");
		expect(container.textContent).toContain("Conversion complete!");
		expect(container.textContent).toContain("Download WEBM");
		expect(container.textContent).not.toContain("Please select a MP4 file.");
	});
});
