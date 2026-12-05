import { Effect } from "effect";
import { NextRequest } from "next/server";
import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	head: vi.fn(),
	sign: vi.fn(),
	video: {
		id: "video",
		ownerId: "owner",
		public: true,
		source: {
			type: "desktopMP4",
			previewKey: "owner/video/.recording/outputs/edit/preview.gif",
		},
	},
}));

vi.mock("@cap/web-backend", async () => {
	const { Effect, Option } = await import("effect");
	return {
		provideOptionalAuth: (effect: unknown) => effect,
		Storage: {
			getAccessForVideo: () =>
				Effect.succeed([
					{ headObject: mocks.head, getSignedObjectUrl: mocks.sign },
				]),
		},
		Videos: Effect.succeed({
			getByIdForViewing: () => Effect.succeed(Option.some([mocks.video])),
		}),
	};
});
vi.mock("@/lib/server", async () => ({
	runPromise: (await import("effect")).Effect.runPromise,
}));
vi.mock("@/lib/loom-preview-gif", () => ({ ensureLoomPreviewGif: vi.fn() }));

import { GET } from "@/app/api/video/preview/route";

describe("video preview redirect", () => {
	beforeEach(() => {
		mocks.head.mockReset().mockReturnValue(Effect.succeed({}));
		mocks.sign
			.mockReset()
			.mockImplementation((key: string) =>
				Effect.succeed(`https://storage.test/${key}?sig=1`),
			);
	});

	it("uses the stored preview key without a storage round trip", async () => {
		const response = await GET(
			new NextRequest("https://cap.test/api/video/preview?videoId=video"),
		);
		expect(response.status).toBe(302);
		expect(mocks.head).not.toHaveBeenCalled();
		expect(mocks.sign).toHaveBeenCalledWith(
			mocks.video.source.previewKey,
			expect.objectContaining({ expiresIn: 7200 }),
		);
		expect(response.headers.get("Cache-Control")).toBe(
			"public, max-age=3600, s-maxage=3600",
		);
		expect(response.headers.get("Location")).toBe(
			`https://storage.test/${mocks.video.source.previewKey}?sig=1`,
		);
	});

	it("falls back to probing the legacy key and caches restricted views privately", async () => {
		mocks.video.source = { type: "desktopMP4" } as never;
		mocks.video.public = false;
		const response = await GET(
			new NextRequest("https://cap.test/api/video/preview?videoId=video", {
				headers: { cookie: "session=1" },
			}),
		);
		expect(response.status).toBe(302);
		expect(mocks.head).toHaveBeenCalledWith(
			"owner/video/preview/animated-preview.gif",
		);
		expect(response.headers.get("Cache-Control")).toBe("private, max-age=300");
		mocks.video.source = {
			type: "desktopMP4",
			previewKey: "owner/video/.recording/outputs/edit/preview.gif",
		};
		mocks.video.public = true;
	});
});
