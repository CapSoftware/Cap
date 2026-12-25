import {
	InstantRecordingUploader,
	initiateMultipartUpload,
	MultipartCompletionUncertainError,
} from "@cap/recorder-core/instant-mp4-uploader";
import type { VideoId } from "@cap/recorder-core/recorder-types";
import {
	canUseRecordingSpoolLocks,
	deleteRecoveredRecordingSpool,
	holdRecordingSpoolLock,
	type RecoveredRecordingSpool,
	updateRecoveredRecordingSpool,
} from "@cap/recorder-core/recording-spool";

export type RecoveredRecordingServerState =
	| "uploading"
	| "saved"
	| "untracked"
	| "missing"
	| "unavailable";

export type RecoveredRecordingUploadResult =
	| { status: "uploaded"; shareUrl: string }
	| { status: "already-saved" }
	| { status: "keep-local" }
	| { status: "busy" }
	| { status: "failed"; error: unknown };

type UploadDependencies = {
	getServerState: (videoId: VideoId) => Promise<RecoveredRecordingServerState>;
	onProgress?: (progress: number) => void;
	sendProgressUpdate?: (
		videoId: VideoId,
		uploaded: number,
		total: number,
	) => Promise<void>;
};

const recoveriesInFlight = new Set<string>();

const isRejectedByServer = (error: unknown) => {
	const status =
		error && typeof error === "object" && "status" in error
			? error.status
			: null;
	return (
		typeof status === "number" &&
		status >= 400 &&
		status < 500 &&
		status !== 408 &&
		status !== 429
	);
};

export const isRecoveredRecordingUploading = (sessionId: string) =>
	recoveriesInFlight.has(sessionId);

export const uploadRecoveredRecording = async (
	spool: RecoveredRecordingSpool,
	{ getServerState, onProgress, sendProgressUpdate }: UploadDependencies,
): Promise<RecoveredRecordingUploadResult> => {
	const target = spool.upload;
	if (!target || spool.partial || spool.blob.size === 0) {
		return { status: "keep-local" };
	}
	if (recoveriesInFlight.has(spool.sessionId)) return { status: "busy" };

	recoveriesInFlight.add(spool.sessionId);
	const release = await holdRecordingSpoolLock(spool.sessionId);
	if (!release && canUseRecordingSpoolLocks()) {
		recoveriesInFlight.delete(spool.sessionId);
		return { status: "busy" };
	}

	const videoId = target.videoId as VideoId;
	let uploader: InstantRecordingUploader | null = null;
	try {
		const state = await getServerState(videoId);
		// Aborting a multipart upload deletes the video's upload row as well as
		// cleaning one up after processing, so only the spool's own record can
		// say a missing row means the recording already reached the server.
		if (state === "saved" || (state === "untracked" && spool.uploaded)) {
			await deleteRecoveredRecordingSpool(spool.sessionId);
			return { status: "already-saved" };
		}
		if (
			state === "missing" ||
			(state === "untracked" && spool.completionUncertain)
		) {
			return { status: "keep-local" };
		}
		if (state === "unavailable") {
			return {
				status: "failed",
				error: new Error("Upload state is unavailable"),
			};
		}

		const mimeType = spool.mimeType || spool.blob.type || "video/webm";
		const session = await initiateMultipartUpload({
			videoId,
			contentType: mimeType,
			subpath: target.subpath,
		});
		uploader = new InstantRecordingUploader({
			videoId,
			uploadId: session.uploadId,
			provider: session.provider,
			mimeType,
			subpath: target.subpath,
			setUploadStatus: () => {},
			sendProgressUpdate: (uploaded, total) =>
				sendProgressUpdate?.(videoId, uploaded, total) ?? Promise.resolve(),
			onChunkStateChange: (chunks) => {
				if (!onProgress || spool.blob.size === 0) return;
				const uploaded = chunks.reduce(
					(total, chunk) => total + chunk.uploadedBytes,
					0,
				);
				onProgress(Math.min(1, uploaded / spool.blob.size));
			},
		});
		await updateRecoveredRecordingSpool(spool.sessionId, {
			completionUncertain: true,
		}).catch(() => {});
		await uploader.finalize({
			finalBlob: spool.blob,
			durationSeconds: Math.max(1, Math.round((spool.durationMs ?? 0) / 1000)),
			width: target.width,
			height: target.height,
			fps: target.fps,
			subpath: target.subpath,
		});
		uploader = null;
		onProgress?.(1);
		await updateRecoveredRecordingSpool(spool.sessionId, {
			uploaded: true,
		}).catch(() => {});
		await deleteRecoveredRecordingSpool(spool.sessionId).catch((error) => {
			console.error(
				"Failed to delete a recovered recording after upload",
				error,
			);
		});
		return { status: "uploaded", shareUrl: target.shareUrl };
	} catch (error) {
		if (uploader && !(error instanceof MultipartCompletionUncertainError)) {
			await updateRecoveredRecordingSpool(spool.sessionId, {
				completionUncertain: false,
			}).catch(() => {});
			await uploader.cancel().catch(() => {});
		}
		if (isRejectedByServer(error)) return { status: "keep-local" };
		return { status: "failed", error };
	} finally {
		release?.();
		recoveriesInFlight.delete(spool.sessionId);
	}
};
