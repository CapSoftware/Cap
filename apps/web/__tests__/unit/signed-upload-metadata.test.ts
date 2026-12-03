import { Effect } from "effect";
import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => {
	const updateWhere = vi.fn(async () => undefined);
	const updateSet = vi.fn(() => ({ where: updateWhere }));
	const db = {
		select: vi.fn(() => ({
			from: vi.fn(() => ({
				where: vi.fn(async () => [
					{
						id: "video-1",
						ownerId: "user-1",
					},
				]),
			})),
		})),
		update: vi.fn(() => ({ set: updateSet })),
	};

	return { createUploadTarget: vi.fn(), db, updateSet, updateWhere };
});

vi.mock("@cap/database", () => ({
	db: () => mocks.db,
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
				Effect.succeed([
					{
						createUploadTarget: mocks.createUploadTarget,
					},
				]),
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

import { app } from "@/app/api/upload/[...route]/signed";
import { FINISHED_UPLOAD_CACHE_CONTROL } from "@/app/api/upload/[...route]/upload-cache-control";

function requestSignedUpload(metadata: Record<string, unknown> = {}) {
	return app.request("https://cap.test/", {
		method: "POST",
		headers: { "Content-Type": "application/json" },
		body: JSON.stringify({
			videoId: "video-1",
			subpath: "segments/video/init.mp4",
			method: "put",
			...metadata,
		}),
	});
}

describe("signed upload metadata", () => {
	beforeEach(() => {
		mocks.createUploadTarget.mockImplementation(() =>
			Effect.succeed({
				type: "put",
				url: "https://upload.test/object",
				headers: { "Content-Type": "video/mp4" },
			}),
		);
		vi.spyOn(console, "log").mockImplementation(() => undefined);
	});

	it("does not update the video when metadata is omitted", async () => {
		const response = await requestSignedUpload();

		expect(response.status).toBe(200);
		expect(await response.json()).toEqual({
			presignedPutData: {
				url: "https://upload.test/object",
				fields: {},
				headers: { "Content-Type": "video/mp4" },
				type: "put",
			},
		});
		expect(mocks.db.update).not.toHaveBeenCalled();
		expect(mocks.updateSet).not.toHaveBeenCalled();
		expect(mocks.updateWhere).not.toHaveBeenCalled();
	});

	it.each([
		["result.mp4", "video/mp4"],
		["segments/video/init.mp4", "video/mp4"],
		["segments/video/segment_001.m4s", "video/mp4"],
		["screenshot/screen-capture.jpg", "image/jpeg"],
		["screenshot/screen-capture.png", "image/png"],
		["output/video_recording_001.ts", "video/mp2t"],
		["audio.mp3", "audio/mpeg"],
	])(
		"caches the finished upload %s immutably as %s",
		async (subpath, contentType) => {
			const response = await requestSignedUpload({ subpath });

			expect(response.status).toBe(200);
			const input = mocks.createUploadTarget.mock.calls.at(-1)?.[1];
			expect(input).toMatchObject({
				cacheControl: FINISHED_UPLOAD_CACHE_CONTROL,
				contentType,
			});
		},
	);

	it.each(["output/video_recording_000.m3u8", "segments/manifest.json"])(
		"does not apply immutable caching to the mutable upload %s",
		async (subpath) => {
			const response = await requestSignedUpload({ subpath });

			expect(response.status).toBe(200);
			const input = mocks.createUploadTarget.mock.calls.at(-1)?.[1];
			expect(input.cacheControl).toBeUndefined();
		},
	);

	it.each([
		["durationInSecs", 0],
		["width", 0],
		["height", 0],
		["fps", 0],
	])("updates the video when %s is supplied", async (field, value) => {
		const response = await requestSignedUpload({ [field]: value });

		expect(response.status).toBe(200);
		expect(mocks.db.update).toHaveBeenCalledTimes(1);
		expect(mocks.updateSet).toHaveBeenCalledTimes(1);
		expect(mocks.updateWhere).toHaveBeenCalledTimes(1);
	});

	it.each([
		"raw-upload.m3u8",
		"result.mpd",
		"source/original.txt",
		"list.ffconcat",
	])("refuses a %s source upload", async (subpath) => {
		const response = await requestSignedUpload({ subpath });

		expect(response.status).toBe(400);
		expect(await response.json()).toEqual({
			error: "This file type cannot be uploaded",
		});
	});

	it.each(["output/video_recording_000.m3u8", "combined-source/stream.m3u8"])(
		"keeps legacy segmented playlist %s uploadable",
		async (subpath) => {
			const response = await requestSignedUpload({ subpath });

			expect(response.status).toBe(200);
		},
	);

	it.each(["../other/raw-upload.mp4", "segments/../../x.mp4", "./result.mp4"])(
		"refuses the path %s",
		async (subpath) => {
			const response = await requestSignedUpload({ subpath });

			expect(response.status).toBe(400);
			expect(await response.json()).toEqual({ error: "Invalid file path" });
		},
	);

	it.each([
		"index.html",
		"segments/page.htm",
		"preview/image.svg",
		"result",
		"result.mp4.xml",
	])("refuses the upload %s", async (subpath) => {
		const response = await requestSignedUpload({ subpath });

		expect(response.status).toBe(400);
		expect(await response.json()).toEqual({
			error: "This file type cannot be uploaded",
		});
	});

	it.each([
		"result.mp4",
		"segments/recording.json",
		"segments/video/segment_001.m4s",
		"screenshot/screen-capture.jpg",
		"screenshot/screen-capture.png",
		"output/video_recording_000.ts",
		"audio.aac",
	])("signs the upload %s", async (subpath) => {
		const response = await requestSignedUpload({ subpath });

		expect(response.status).toBe(200);
	});

	it("refuses batches that include an unsupported file type", async () => {
		const response = await app.request("https://cap.test/batch", {
			method: "POST",
			headers: { "Content-Type": "application/json" },
			body: JSON.stringify({
				videoId: "video-1",
				subpaths: ["segments/video/init.mp4", "segments/index.html"],
			}),
		});

		expect(response.status).toBe(400);
	});

	it("signs the batch uploads a recording uses", async () => {
		const response = await app.request("https://cap.test/batch", {
			method: "POST",
			headers: { "Content-Type": "application/json" },
			body: JSON.stringify({
				videoId: "video-1",
				subpaths: [
					"segments/video/init.mp4",
					"segments/audio/init.mp4",
					"segments/manifest.json",
					"segments/video/segment_001.m4s",
					"segments/audio/segment_001.m4s",
				],
			}),
		});

		expect(response.status).toBe(200);
		const inputs = new Map(
			mocks.createUploadTarget.mock.calls.map(([key, input]) => [key, input]),
		);
		expect(
			inputs.get("user-1/video-1/segments/video/segment_001.m4s"),
		).toMatchObject({
			cacheControl: FINISHED_UPLOAD_CACHE_CONTROL,
			contentType: "video/mp4",
		});
		expect(
			inputs.get("user-1/video-1/segments/manifest.json")?.cacheControl,
		).toBeUndefined();
	});

	it("refuses batches that include a playlist source", async () => {
		const response = await app.request("https://cap.test/batch", {
			method: "POST",
			headers: { "Content-Type": "application/json" },
			body: JSON.stringify({
				videoId: "video-1",
				subpaths: ["segments/video/init.mp4", "raw-upload.m3u8"],
			}),
		});

		expect(response.status).toBe(400);
	});
});
