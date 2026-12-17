import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	initiate: vi.fn(),
	finalize: vi.fn(),
	cancel: vi.fn(),
	hold: vi.fn(),
	locksAvailable: vi.fn(() => true),
	deleteSpool: vi.fn(),
	markUploaded: vi.fn(),
	uploaderOptions: [] as Array<Record<string, unknown>>,
}));

vi.mock("@cap/recorder-core/instant-mp4-uploader", async (original) => ({
	...(await original<object>()),
	initiateMultipartUpload: mocks.initiate,
	InstantRecordingUploader: class {
		finalize = mocks.finalize;
		cancel = mocks.cancel;
		constructor(options: Record<string, unknown>) {
			mocks.uploaderOptions.push(options);
		}
	},
}));
vi.mock("@cap/recorder-core/recording-spool", () => ({
	canUseRecordingSpoolLocks: mocks.locksAvailable,
	holdRecordingSpoolLock: mocks.hold,
	deleteRecoveredRecordingSpool: mocks.deleteSpool,
	updateRecoveredRecordingSpool: mocks.markUploaded,
}));

import { MultipartCompletionUncertainError } from "@cap/recorder-core/instant-mp4-uploader";
import type { RecoveredRecordingSpool } from "@cap/recorder-core/recording-spool";
import { uploadRecoveredRecording } from "@/app/(org)/dashboard/caps/components/web-recorder-dialog/recovered-recording-upload";

const spool = (
	overrides: Partial<RecoveredRecordingSpool> = {},
): RecoveredRecordingSpool => ({
	sessionId: "session",
	mimeType: "video/mp4",
	totalBytes: 5,
	chunkCount: 1,
	createdAt: 0,
	updatedAt: 0,
	durationMs: 61_400,
	upload: {
		videoId: "video",
		shareUrl: "https://cap.so/s/video",
		subpath: "raw-upload.mp4",
		width: 1280,
		height: 720,
		fps: 30,
	},
	blob: new Blob(["saved"], { type: "video/mp4" }),
	...overrides,
});

describe("uploading a recovered recording", () => {
	let release: ReturnType<typeof vi.fn>;

	beforeEach(() => {
		vi.clearAllMocks();
		mocks.uploaderOptions.length = 0;
		release = vi.fn();
		mocks.hold.mockResolvedValue(release);
		mocks.locksAvailable.mockReturnValue(true);
		mocks.initiate.mockResolvedValue({ uploadId: "upload", provider: "s3" });
		mocks.finalize.mockResolvedValue(undefined);
		mocks.cancel.mockResolvedValue(undefined);
		mocks.deleteSpool.mockResolvedValue(undefined);
		mocks.markUploaded.mockResolvedValue(undefined);
	});

	it("uploads the whole backup to the original video and then deletes it", async () => {
		const getServerState = vi.fn(async () => "uploading" as const);
		const backup = spool();
		const result = await uploadRecoveredRecording(backup, { getServerState });
		expect(result).toEqual({
			status: "uploaded",
			shareUrl: "https://cap.so/s/video",
		});
		expect(getServerState).toHaveBeenCalledWith("video");
		expect(mocks.initiate).toHaveBeenCalledWith({
			videoId: "video",
			contentType: "video/mp4",
			subpath: "raw-upload.mp4",
		});
		expect(mocks.finalize).toHaveBeenCalledWith({
			finalBlob: backup.blob,
			durationSeconds: 61,
			width: 1280,
			height: 720,
			fps: 30,
			subpath: "raw-upload.mp4",
		});
		expect(mocks.markUploaded).toHaveBeenCalledWith("session", {
			completionUncertain: true,
		});
		expect(mocks.markUploaded).toHaveBeenCalledWith("session", {
			uploaded: true,
		});
		expect(mocks.markUploaded.mock.invocationCallOrder[0] ?? 0).toBeLessThan(
			mocks.finalize.mock.invocationCallOrder[0] ?? 0,
		);
		expect(mocks.deleteSpool).toHaveBeenCalledWith("session");
		expect(mocks.markUploaded.mock.invocationCallOrder[0] ?? 0).toBeLessThan(
			mocks.deleteSpool.mock.invocationCallOrder[0] ?? 0,
		);
		expect(release).toHaveBeenCalledOnce();
	});

	it("uploads when the server has no upload row and the backup was never confirmed", async () => {
		const result = await uploadRecoveredRecording(spool(), {
			getServerState: async () => "untracked",
		});
		expect(result.status).toBe("uploaded");
		expect(mocks.initiate).toHaveBeenCalledOnce();
	});

	it("deletes a backup that was confirmed uploaded once the server row is gone", async () => {
		const result = await uploadRecoveredRecording(spool({ uploaded: true }), {
			getServerState: async () => "untracked",
		});
		expect(result).toEqual({ status: "already-saved" });
		expect(mocks.initiate).not.toHaveBeenCalled();
		expect(mocks.deleteSpool).toHaveBeenCalledWith("session");
	});

	it("deletes the backup without uploading when the server already has the recording", async () => {
		const result = await uploadRecoveredRecording(spool(), {
			getServerState: async () => "saved",
		});
		expect(result).toEqual({ status: "already-saved" });
		expect(mocks.initiate).not.toHaveBeenCalled();
		expect(mocks.deleteSpool).toHaveBeenCalledWith("session");
	});

	it.each(["missing"] as const)(
		"keeps the backup on this device when the server reports %s",
		async (state) => {
			const result = await uploadRecoveredRecording(spool(), {
				getServerState: async () => state,
			});
			expect(result).toEqual({ status: "keep-local" });
			expect(mocks.initiate).not.toHaveBeenCalled();
			expect(mocks.deleteSpool).not.toHaveBeenCalled();
		},
	);

	it("keeps a backup with no upload target on this device", async () => {
		const getServerState = vi.fn();
		const result = await uploadRecoveredRecording(
			spool({ upload: undefined }),
			{ getServerState },
		);
		expect(result).toEqual({ status: "keep-local" });
		expect(getServerState).not.toHaveBeenCalled();
		expect(mocks.hold).not.toHaveBeenCalled();
	});

	it("leaves a backup to the tab that holds its lock", async () => {
		mocks.hold.mockResolvedValue(null);
		const getServerState = vi.fn();
		const result = await uploadRecoveredRecording(spool(), { getServerState });
		expect(result).toEqual({ status: "busy" });
		expect(getServerState).not.toHaveBeenCalled();
	});

	it("runs one upload per backup in this tab", async () => {
		const asked = Promise.withResolvers<void>();
		const state = Promise.withResolvers<"uploading">();
		const getServerState = vi.fn(() => {
			asked.resolve();
			return state.promise;
		});
		const first = uploadRecoveredRecording(spool(), { getServerState });
		const second = await uploadRecoveredRecording(spool(), { getServerState });
		expect(second).toEqual({ status: "busy" });
		await asked.promise;
		state.resolve("uploading");
		expect((await first).status).toBe("uploaded");
		expect(getServerState).toHaveBeenCalledOnce();
	});

	it("aborts a failed upload and keeps the backup for the next try", async () => {
		const error = new Error("Network failed");
		mocks.finalize.mockRejectedValue(error);
		const result = await uploadRecoveredRecording(spool(), {
			getServerState: async () => "uploading",
		});
		expect(result).toEqual({ status: "failed", error });
		expect(mocks.markUploaded).toHaveBeenLastCalledWith("session", {
			completionUncertain: false,
		});
		expect(mocks.cancel).toHaveBeenCalledOnce();
		expect(mocks.deleteSpool).not.toHaveBeenCalled();
		expect(release).toHaveBeenCalledOnce();
	});

	it("leaves an uncertain completion in place for the next check", async () => {
		mocks.finalize.mockRejectedValue(new MultipartCompletionUncertainError());
		const result = await uploadRecoveredRecording(spool(), {
			getServerState: async () => "uploading",
		});
		expect(result.status).toBe("failed");
		expect(mocks.cancel).not.toHaveBeenCalled();
		expect(mocks.markUploaded).toHaveBeenCalledWith("session", {
			completionUncertain: true,
		});
		expect(mocks.markUploaded).not.toHaveBeenCalledWith("session", {
			completionUncertain: false,
		});
		expect(mocks.deleteSpool).not.toHaveBeenCalled();
	});

	it("keeps a backup local when its completion was uncertain and the row is gone", async () => {
		const result = await uploadRecoveredRecording(
			spool({ completionUncertain: true }),
			{ getServerState: async () => "untracked" },
		);
		expect(result).toEqual({ status: "keep-local" });
		expect(mocks.initiate).not.toHaveBeenCalled();
		expect(mocks.deleteSpool).not.toHaveBeenCalled();
	});

	it("does not upload while the server state is unknown", async () => {
		const result = await uploadRecoveredRecording(spool(), {
			getServerState: async () => "unavailable",
		});
		expect(result.status).toBe("failed");
		expect(mocks.initiate).not.toHaveBeenCalled();
		expect(mocks.deleteSpool).not.toHaveBeenCalled();
	});

	it("keeps a recording the browser cut short on this device", async () => {
		const getServerState = vi.fn();
		const result = await uploadRecoveredRecording(spool({ partial: true }), {
			getServerState,
		});
		expect(result).toEqual({ status: "keep-local" });
		expect(getServerState).not.toHaveBeenCalled();
	});

	it("keeps the backup and stops retrying when the server rejects the upload", async () => {
		mocks.finalize.mockRejectedValue(
			Object.assign(new Error("Recording exceeds the limit"), { status: 403 }),
		);
		const result = await uploadRecoveredRecording(spool(), {
			getServerState: async () => "uploading",
		});
		expect(result).toEqual({ status: "keep-local" });
		expect(mocks.deleteSpool).not.toHaveBeenCalled();
	});
});
