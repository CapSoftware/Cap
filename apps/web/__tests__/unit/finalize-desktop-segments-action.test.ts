import { Video } from "@cap/web-domain";
import { beforeEach, describe, expect, it, vi } from "vitest";

const { getCurrentUser, completeDesktopSegmentsManifestAndQueue } = vi.hoisted(
	() => ({
		getCurrentUser: vi.fn(),
		completeDesktopSegmentsManifestAndQueue: vi.fn(),
	}),
);

vi.mock("@cap/database/auth/session", () => ({ getCurrentUser }));
vi.mock("@/lib/desktop-segments-recovery", () => ({
	completeDesktopSegmentsManifestAndQueue,
}));

import { finalizeDesktopSegmentsRecording } from "@/actions/video/finalize-desktop-segments";

const videoId = Video.VideoId.make("video123");

describe("finalizeDesktopSegmentsRecording", () => {
	beforeEach(() => {
		vi.clearAllMocks();
		getCurrentUser.mockResolvedValue({ id: "owner123" });
	});

	it("returns an unfinished upload as a readable failure instead of throwing", async () => {
		completeDesktopSegmentsManifestAndQueue.mockResolvedValue({
			status: "source-incomplete",
		});

		await expect(
			finalizeDesktopSegmentsRecording({ videoId }),
		).resolves.toEqual({
			success: false,
			error:
				"This recording has not finished uploading. Keep Cap open on the recording device to complete the upload. Uploaded files are retained.",
		});
	});

	it.each([
		["not-found", "Video not found"],
		["not-segmented", "Video is not a segmented recording"],
		["missing-manifest", "Segment manifest not found"],
		["invalid-manifest", "Segment manifest is invalid"],
		["no-video-segments", "No video segments found"],
		["manifest-changed", "Segment manifest changed while finalizing"],
	])("returns %s as a failure", async (status, error) => {
		completeDesktopSegmentsManifestAndQueue.mockResolvedValue({
			status,
			error: "parse error",
		});

		await expect(
			finalizeDesktopSegmentsRecording({ videoId }),
		).resolves.toEqual({ success: false, error });
	});

	it("returns a signed-out caller as a failure without finalizing", async () => {
		getCurrentUser.mockResolvedValue(null);

		await expect(
			finalizeDesktopSegmentsRecording({ videoId }),
		).resolves.toEqual({ success: false, error: "Unauthorized" });
		expect(completeDesktopSegmentsManifestAndQueue).not.toHaveBeenCalled();
	});

	it.each([
		{ status: "queued", manifestCompleted: false, videoSegments: 4 },
		{ status: "already-finalized" },
		{ status: "source-committing" },
	])("treats %j as finalized", async (result) => {
		completeDesktopSegmentsManifestAndQueue.mockResolvedValue(result);

		await expect(
			finalizeDesktopSegmentsRecording({ videoId }),
		).resolves.toEqual({ success: true, result });
		expect(completeDesktopSegmentsManifestAndQueue).toHaveBeenCalledWith({
			videoId,
			userId: "owner123",
		});
	});
});
