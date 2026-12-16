import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	video: { id: "video-1", ownerId: "user-1", isScreenshot: true },
	createUploadTarget: vi.fn(),
}));

vi.mock("@cap/database", () => ({
	db: () => ({
		select: () => ({
			from: () => ({ where: async () => [mocks.video] }),
		}),
		update: () => ({ set: () => ({ where: async () => undefined }) }),
	}),
	updateIfDefined: (value: unknown, column: unknown) => value ?? column,
}));

vi.mock("@cap/database/auth/session", () => ({
	getCurrentUser: vi.fn(async () => ({ id: "user-1" })),
}));

vi.mock("@cap/env", () => ({
	buildEnv: { NEXT_PUBLIC_WEB_URL: "https://cap.test" },
}));

vi.mock("@cap/web-backend", async () => {
	const { Effect } = await import("effect");
	return {
		Storage: {
			getAccessForVideo: vi.fn(() =>
				Effect.succeed([{ createUploadTarget: mocks.createUploadTarget }]),
			),
		},
	};
});

vi.mock("@/lib/server", async () => {
	const { Effect } = await import("effect");
	return { runPromise: Effect.runPromise };
});

vi.mock("@/lib/video-storage", () => ({
	decodeStorageVideo: (video: unknown) => video,
}));

import { Effect } from "effect";
import { app } from "@/app/api/upload/[...route]/signed";

type UploadInput = { cacheControl?: string; contentType: string };

const requestSignedUpload = (subpath: string) =>
	app.request("https://cap.test/", {
		method: "POST",
		headers: { "Content-Type": "application/json" },
		body: JSON.stringify({ videoId: "video-1", subpath, method: "put" }),
	});

const lastUploadInput = () =>
	mocks.createUploadTarget.mock.calls.at(-1)?.[1] as UploadInput;

describe("signed upload Cache-Control", () => {
	beforeEach(() => {
		vi.spyOn(console, "log").mockImplementation(() => undefined);
		mocks.video.isScreenshot = true;
		mocks.createUploadTarget.mockReset();
		mocks.createUploadTarget.mockImplementation(
			(_key: string, input: UploadInput) =>
				Effect.succeed({
					type: "put",
					url: "https://upload.test/object",
					headers: {
						"Content-Type": input.contentType,
						...(input.cacheControl
							? { "Cache-Control": input.cacheControl }
							: {}),
					},
				}),
		);
	});

	it.each([
		["screenshot/screen-capture.png", "image/png"],
		["screenshot/screen-capture.jpg", "image/jpeg"],
		["screenshot/screen-capture.jpeg", "image/jpeg"],
	])("signs %s with no-cache and returns the header", async (subpath, type) => {
		const response = await requestSignedUpload(subpath);

		expect(response.status).toBe(200);
		expect(mocks.createUploadTarget).toHaveBeenCalledWith(
			`user-1/video-1/${subpath}`,
			expect.objectContaining({ cacheControl: "no-cache" }),
		);
		const body = await response.json();
		expect(body.presignedPutData.headers).toEqual({
			"Content-Type": type,
			"Cache-Control": "no-cache",
		});
	});

	it.each([
		"result.mp4",
		"screenshot/thumbnail.png",
		"screen-capture.png",
		"segments/video/init.mp4",
	])("leaves %s on a screenshot without Cache-Control", async (subpath) => {
		const response = await requestSignedUpload(subpath);

		expect(response.status).toBe(200);
		expect(lastUploadInput()).not.toHaveProperty("cacheControl");
		const body = await response.json();
		expect(body.presignedPutData.headers).not.toHaveProperty("Cache-Control");
	});

	it("leaves a recording's screen-capture image without Cache-Control", async () => {
		mocks.video.isScreenshot = false;

		const response = await requestSignedUpload("screenshot/screen-capture.png");

		expect(response.status).toBe(200);
		expect(lastUploadInput()).not.toHaveProperty("cacheControl");
	});
});
