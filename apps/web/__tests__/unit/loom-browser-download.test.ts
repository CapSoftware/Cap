import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
	extractLoomVideoId,
	resolveLoomBrowserDownload,
} from "@/lib/loom-browser-download";

describe("loom-browser-download", () => {
	beforeEach(() => {
		vi.stubGlobal("fetch", vi.fn());
	});

	afterEach(() => {
		vi.unstubAllGlobals();
		vi.resetModules();
	});

	it("extracts Loom share IDs without loading the share page", () => {
		expect(
			extractLoomVideoId(
				"https://www.loom.com/share/0123456789abcdef0123456789abcdef",
			),
		).toBe("0123456789abcdef0123456789abcdef");
		expect(extractLoomVideoId("https://example.com/share/not-loom")).toBeNull();
	});

	it.each([
		"https://www.loom.com.evil.test/share/0123456789abcdef0123456789abcdef",
		"https://notloom.com/share/0123456789abcdef0123456789abcdef",
		"http://www.loom.com/share/0123456789abcdef0123456789abcdef",
		"https://user:pass@www.loom.com/share/0123456789abcdef0123456789abcdef",
		"https://www.loom.com/share/aaaaaaaaaa%2Fextra",
		"https://www.loom.com/share/short",
		"https://www.loom.com/share/aaaaaaaaaa?irrelevant=no#x",
	])(
		"rejects invalid Loom browser download URLs or keeps safe IDs: %s",
		async (url) => {
			const valid = url.includes("aaaaaaaaaa?irrelevant");
			expect(extractLoomVideoId(url)).toBe(valid ? "aaaaaaaaaa" : null);
			if (!valid) {
				await expect(resolveLoomBrowserDownload(url)).resolves.toMatchObject({
					success: false,
				});
				expect(fetch).not.toHaveBeenCalled();
			}
		},
	);

	it("accepts real Loom subdomains with no credentials", () => {
		expect(
			extractLoomVideoId(
				"https://loom.com/share/0123456789abcdef0123456789abcdef?sid=1",
			),
		).toBe("0123456789abcdef0123456789abcdef");
	});

	it("resolves direct MP4 downloads in the browser", async () => {
		const fetchMock = vi.mocked(fetch);
		fetchMock.mockImplementation(async (input) => {
			const url = input.toString();

			if (url.includes("/transcoded-url")) {
				return {
					ok: true,
					status: 200,
					text: async () =>
						JSON.stringify({ url: "https://cdn.loom.com/video.mp4" }),
				} as Response;
			}

			if (url === "https://www.loom.com/graphql") {
				return {
					ok: true,
					json: async () => ({
						data: { getVideo: { name: "Direct download" } },
					}),
				} as Response;
			}

			if (url.includes("/v1/oembed")) {
				return {
					ok: true,
					json: async () => ({ duration: 42, width: 1920, height: 1080 }),
				} as Response;
			}

			throw new Error(`Unexpected fetch: ${url}`);
		});

		await expect(
			resolveLoomBrowserDownload(
				"https://www.loom.com/share/0123456789abcdef0123456789abcdef",
			),
		).resolves.toEqual({
			success: true,
			videoId: "0123456789abcdef0123456789abcdef",
			videoName: "Direct download",
			downloadUrl: "https://cdn.loom.com/video.mp4",
			downloadMode: "direct-download",
			durationSeconds: 42,
			width: 1920,
			height: 1080,
		});
		expect(
			fetchMock.mock.calls.some(([input]) =>
				input.toString().startsWith("https://www.loom.com/share/"),
			),
		).toBe(false);
	});

	it("keeps DASH manifests on the browser conversion path", async () => {
		const fetchMock = vi.mocked(fetch);
		fetchMock.mockImplementation(async (input) => {
			const url = input.toString();

			if (url.includes("/transcoded-url")) {
				return {
					ok: false,
					status: 204,
					text: async () => "",
				} as Response;
			}

			if (url.includes("/raw-url")) {
				return {
					ok: true,
					status: 200,
					text: async () =>
						JSON.stringify({
							url: "https://luna.loom.com/id/video/resource/dash/playlistmultibitrate.mpd?Policy=abc",
						}),
				} as Response;
			}

			if (url === "https://www.loom.com/graphql") {
				return {
					ok: true,
					json: async () => ({
						data: { getVideo: { name: "DASH download" } },
					}),
				} as Response;
			}

			if (url.includes("/v1/oembed")) {
				return {
					ok: true,
					json: async () => ({ duration: 20, width: 1280, height: 720 }),
				} as Response;
			}

			throw new Error(`Unexpected fetch: ${url}`);
		});

		await expect(
			resolveLoomBrowserDownload(
				"https://www.loom.com/share/0123456789abcdef0123456789abcdef",
			),
		).resolves.toMatchObject({
			success: true,
			downloadMode: "browser-conversion",
			downloadUrl:
				"https://luna.loom.com/id/video/resource/dash/playlistmultibitrate.mpd?Policy=abc",
		});
	});
});
