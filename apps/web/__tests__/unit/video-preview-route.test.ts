import { NextRequest } from "next/server";
import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	video: { id: "video", ownerId: "owner" },
	view: "allowed",
	hasPreview: true,
	storage: vi.fn(),
	signedUrl: "https://storage.example.com/preview.gif?signature=example",
}));

vi.mock("@cap/web-backend", async () => {
	const { Policy, Video } = await import("@cap/web-domain");
	const { Effect, Option } = await import("effect");
	return {
		provideOptionalAuth: (effect: unknown) => effect,
		Storage: {
			getAccessForVideo: () => {
				mocks.storage();
				return Effect.succeed([
					{
						headObject: () =>
							mocks.hasPreview
								? Effect.void
								: Effect.fail(new Error("Preview unavailable")),
						getSignedObjectUrl: () => Effect.succeed(mocks.signedUrl),
					},
				]);
			},
		},
		Videos: Effect.succeed({
			getByIdForViewing: () => {
				if (mocks.view === "denied")
					return Effect.fail(new Policy.PolicyDeniedError());
				if (mocks.view === "password-required")
					return Effect.fail(
						new Video.VerifyVideoPasswordError({
							id: Video.VideoId.make(mocks.video.id),
							cause: "not-provided",
						}),
					);
				return Effect.succeed(
					mocks.view === "missing" ? Option.none() : Option.some([mocks.video]),
				);
			},
		}),
	};
});

vi.mock("@/lib/loom-preview-gif", () => ({}));
vi.mock("@/lib/server", async () => {
	const { Effect } = await import("effect");
	return { runPromise: Effect.runPromise };
});

import { GET, HEAD } from "@/app/api/video/preview/route";

describe("video preview redirects", () => {
	beforeEach(() => {
		mocks.view = "allowed";
		mocks.hasPreview = true;
		mocks.storage.mockClear();
	});

	it.each([
		["GET", GET],
		["HEAD", HEAD],
	] as const)(
		"keeps signed preview redirects private for %s",
		async (method, handler) => {
			const response = await handler(
				new NextRequest("https://cap.test/api/video/preview?videoId=video", {
					method,
				}),
			);

			expect(response.status).toBe(302);
			expect(response.headers.get("location")).toBe(mocks.signedUrl);
			expect(response.headers.get("cache-control")).toBe(
				"private, no-store, max-age=0",
			);
		},
	);

	it.each(["missing-video", "missing-preview"])(
		"keeps the Open Graph fallback for %s",
		async (reason) => {
			if (reason === "missing-video") mocks.view = "missing";
			else mocks.hasPreview = false;
			const response = await GET(
				new NextRequest(
					"https://cap.test/api/video/preview?videoId=video&fallback=og",
				),
			);

			expect(response.status).toBe(302);
			expect(response.headers.get("location")).toBe(
				"https://cap.test/api/video/og?videoId=video",
			);
			expect(response.headers.get("cache-control")).toBe(
				"private, no-store, max-age=0",
			);
		},
	);

	it.each(["denied", "password-required"])(
		"returns a private 404 when access is %s",
		async (view) => {
			mocks.view = view;
			const response = await GET(
				new NextRequest(
					"https://cap.test/api/video/preview?videoId=video&fallback=og",
				),
			);

			expect(response.status).toBe(404);
			expect(response.headers.get("location")).toBeNull();
			expect(response.headers.get("cache-control")).toBe(
				"private, no-store, max-age=0",
			);
			expect(mocks.storage).not.toHaveBeenCalled();
		},
	);

	it("keeps a missing video private without an Open Graph fallback", async () => {
		mocks.view = "missing";
		const response = await GET(
			new NextRequest(
				"https://cap.test/api/video/preview?videoId=video&fallback=none",
			),
		);

		expect(response.status).toBe(404);
		expect(response.headers.get("cache-control")).toBe(
			"private, no-store, max-age=0",
		);
	});
});
