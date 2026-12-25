import { moveRecordingSpoolToInMemoryBackup } from "@cap/recorder-core/recording-spool-fallback";
import { describe, expect, it } from "vitest";

const blobToText = async (blob: Blob) =>
	new TextDecoder().decode(await blob.arrayBuffer());

describe("moveRecordingSpoolToInMemoryBackup", () => {
	it("merges recovered chunks with later in-memory chunks without duplicating them", async () => {
		let retainedChunks = [new Blob(["older"], { type: "video/webm" })];
		let releaseRecovery = null as (() => void) | null;

		let replaceCalls = 0;

		const transitionPromise = moveRecordingSpoolToInMemoryBackup({
			spool: {
				recoverBlob: () =>
					new Promise<Blob>((resolve) => {
						releaseRecovery = () =>
							resolve(new Blob(["persisted"], { type: "video/webm" }));
					}),
			},
			setLocalRecordingStrategy: () => {
				retainedChunks = [];
			},
			getRetainedChunks: () => [...retainedChunks],
			replaceLocalRecording: (chunks) => {
				replaceCalls += 1;
				retainedChunks = chunks;
			},
		});

		retainedChunks = [
			...retainedChunks,
			new Blob(["later"], { type: "video/webm" }),
		];

		releaseRecovery?.();
		await transitionPromise;

		expect(replaceCalls).toBe(1);
		expect(retainedChunks).toHaveLength(2);
		expect(await blobToText(new Blob(retainedChunks))).toBe("persistedlater");
	});
});
