import { NextRequest } from "next/server";
import { expect, it, vi } from "vitest";

const previewUrl = "https://storage.test/preview.gif";

vi.mock("@cap/web-backend", () => ({
	provideOptionalAuth: (effect: unknown) => effect,
	Storage: {},
	Videos: {},
}));
vi.mock("@/lib/loom-preview-gif", () => ({ ensureLoomPreviewGif: vi.fn() }));
vi.mock("@/lib/server", () => ({ runPromise: async () => previewUrl }));

import { GET } from "@/app/api/video/preview/route";

it("redirects to the preview and lets the browser cache it", async () => {
	const response = await GET(
		new NextRequest("https://cap.test/api/video/preview?videoId=video-1"),
	);
	expect(response.status).toBe(302);
	expect(response.headers.get("Location")).toBe(previewUrl);
	expect(response.headers.get("Cache-Control")).toBe("private, max-age=300");
});
