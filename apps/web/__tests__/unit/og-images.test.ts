import { createHmac } from "node:crypto";
import { NextRequest } from "next/server";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { dub } from "../../../../packages/utils/src/lib/dub";
import { GET as getMarketingOg } from "../../app/api/og/route";
import { signOgParams, verifyOgSignature } from "../../lib/og/signature";
import { ogImageUrl } from "../../lib/og/url";
import { formatDuration, renderVideoOg } from "../../lib/og/video-og";
import {
	canonicalVideoShareUrl,
	richVideoLinkHtml,
	videoPreviewImageUrl,
} from "../../lib/video-share-clipboard";

const pngSize = (buf: Buffer) => {
	// PNG: 8-byte signature, IHDR length+type, then width/height (big endian).
	expect(buf.subarray(0, 8)).toEqual(
		Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
	);
	return { width: buf.readUInt32BE(16), height: buf.readUInt32BE(20) };
};

const renderMarketing = async (query: string) => {
	const res = await getMarketingOg(
		new NextRequest(`http://localhost:3000/api/og${query}`),
	);
	expect(res.status).toBe(200);
	return Buffer.from(await res.arrayBuffer());
};

describe("/api/og", () => {
	beforeEach(() => {
		vi.stubEnv("NEXTAUTH_SECRET", "og-images-test-secret");
	});

	afterEach(() => {
		vi.unstubAllEnvs();
	});

	it("renders the default 1200x630 PNG with immutable caching", async () => {
		const res = await getMarketingOg(
			new NextRequest("http://localhost:3000/api/og"),
		);
		expect(res.status).toBe(200);
		expect(res.headers.get("content-type")).toContain("image/png");
		expect(res.headers.get("cache-control")).toContain("immutable");
		expect(res.headers.get("x-robots-tag")).toBe("noindex");
		const { width, height } = pngSize(Buffer.from(await res.arrayBuffer()));
		expect(width).toBe(1200);
		expect(height).toBe(630);
	});

	it("renders signed titles", async () => {
		const url = ogImageUrl({
			title: "Simple, transparent pricing",
			tag: "Pricing",
			description: "Free for individuals. Powerful for teams.",
		});
		expect(url).toMatch(/^\/api\/og\?/);
		const signedPng = await renderMarketing(url.replace("/api/og", ""));
		const defaultPng = await renderMarketing("");
		expect(pngSize(signedPng)).toEqual({ width: 1200, height: 630 });
		// The signed title actually renders (differs from the default image).
		expect(signedPng.equals(defaultPng)).toBe(false);
	});

	it("serves the default image for unsigned or forged params", async () => {
		const defaultPng = await renderMarketing("");
		const unsigned = await renderMarketing(
			"?title=Free%20Bitcoin%20at%20evil.example",
		);
		const forged = await renderMarketing(
			"?title=Free%20Bitcoin%20at%20evil.example&s=0000000000000000000000000000000",
		);
		// Signature for one title doesn't authorize different text.
		const replayed = await renderMarketing(
			`?title=${encodeURIComponent("Totally different words")}&s=${signOgParams(
				{ title: "Simple, transparent pricing" },
			)}`,
		);
		expect(unsigned.equals(defaultPng)).toBe(true);
		expect(forged.equals(defaultPng)).toBe(true);
		expect(replayed.equals(defaultPng)).toBe(true);
	});

	it("verifies signatures over all params", () => {
		const params = { title: "A", tag: "B", description: "C" };
		expect(verifyOgSignature(params, signOgParams(params))).toBe(true);
		expect(
			verifyOgSignature({ ...params, tag: "X" }, signOgParams(params)),
		).toBe(false);
		expect(verifyOgSignature(params, null)).toBe(false);
	});
});

describe("/api/og signing secret", () => {
	const emptyKeySignature = (title: string, description: string) =>
		createHmac("sha256", "")
			.update([title, "", description].join("\n"))
			.digest("hex")
			.slice(0, 32);

	afterEach(() => {
		vi.unstubAllEnvs();
	});

	it.each([
		["empty", ""],
		["unset", undefined],
	])(
		"serves the default image when NEXTAUTH_SECRET is %s",
		async (_label, value) => {
			vi.stubEnv("NEXTAUTH_SECRET", value);
			const params = {
				title: "Custom headline",
				description: "Custom description",
			};
			const signature = emptyKeySignature(params.title, params.description);

			expect(signOgParams(params)).toBe("");
			expect(verifyOgSignature(params, signature)).toBe(false);
			expect(verifyOgSignature(params, signOgParams(params))).toBe(false);

			const defaultPng = await renderMarketing("");
			const custom = await renderMarketing(
				`?title=${encodeURIComponent(params.title)}&description=${encodeURIComponent(
					params.description,
				)}&s=${signature}`,
			);
			expect(custom.equals(defaultPng)).toBe(true);
		},
	);

	it("signs with the configured NEXTAUTH_SECRET", () => {
		vi.stubEnv("NEXTAUTH_SECRET", "og-signing-secret");
		const params = { title: "A", description: "C" };
		expect(verifyOgSignature(params, signOgParams(params))).toBe(true);
		expect(verifyOgSignature(params, emptyKeySignature("A", "C"))).toBe(false);
	});
});

describe("video og", () => {
	it("renders the video layout with caching headers", async () => {
		const res = await renderVideoOg({
			kind: "video",
			video: {
				title: "Cap walkthrough",
				ownerName: "Richie",
				duration: 204,
			},
		});
		expect(res.status).toBe(200);
		expect(res.headers.get("cache-control")).toContain(
			"stale-while-revalidate",
		);
		const { width, height } = pngSize(Buffer.from(await res.arrayBuffer()));
		expect(width).toBe(1200);
		expect(height).toBe(630);
	});

	it.each(["locked", "password", "not-found"] as const)(
		"renders the %s variant",
		async (kind) => {
			const res = await renderVideoOg({ kind });
			expect(res.status).toBe(200);
			pngSize(Buffer.from(await res.arrayBuffer()));
		},
	);

	it("formats durations", () => {
		expect(formatDuration(0)).toBe("0:00");
		expect(formatDuration(64.4)).toBe("1:04");
		expect(formatDuration(204)).toBe("3:24");
		expect(formatDuration(3671)).toBe("1:01:11");
	});
});

describe("rich share link", () => {
	it("canonicalizes legacy video share links", () => {
		expect(canonicalVideoShareUrl("https://cap.link/abc123")).toBe(
			"https://cap.so/s/abc123",
		);
		expect(canonicalVideoShareUrl("https://cap.link/abc123?t=42")).toBe(
			"https://cap.so/s/abc123?t=42",
		);
		expect(canonicalVideoShareUrl("https://cap.link/video/demo.mp4")).toBe(
			"https://cap.link/video/demo.mp4",
		);
		expect(canonicalVideoShareUrl("https://team.example/s/abc123")).toBe(
			"https://team.example/s/abc123",
		);
	});

	it("builds the preview image url", () => {
		expect(videoPreviewImageUrl("https://cap.so", "abc123")).toBe(
			"https://cap.so/api/video/preview?videoId=abc123&fallback=og",
		);
	});

	it("escapes html in the clipboard markup", () => {
		const html = richVideoLinkHtml({
			url: 'https://cap.so/s/abc?"><script>',
			title: '<img onerror=alert(1)> & "quotes"',
			previewImageUrl: "https://cap.so/api/video/preview?videoId=abc",
		});
		expect(html).not.toContain("<script>");
		expect(html).not.toContain("<img onerror");
		expect(html).toContain("&lt;img onerror");
		expect(html).toContain("&amp;");
		// The link and image are still present.
		expect(html).toContain('<a href="https://cap.so/s/abc?&quot;&gt;');
		expect(html).toContain("<img src=");
	});

	it("shows the share URL as text in the clipboard markup", () => {
		const html = richVideoLinkHtml({
			url: "https://cap.link/abc123?t=12",
			title: "Weekly update",
			previewImageUrl: "https://cap.so/api/video/preview?videoId=abc123",
		});
		const text = html
			.replace(/<\/p>/g, "\n")
			.replace(/<[^>]+>/g, "")
			.trim();
		expect(text).toBe("Weekly update\nhttps://cap.so/s/abc123?t=12");
	});
});

describe("Dub link creation", () => {
	it("does not make a network request", async () => {
		const fetchSpy = vi.spyOn(globalThis, "fetch");

		await dub().links.create({
			url: "https://cap.so/s/abc123",
			domain: "cap.link",
			key: "abc123",
		});

		expect(fetchSpy).not.toHaveBeenCalled();
		fetchSpy.mockRestore();
	});
});
