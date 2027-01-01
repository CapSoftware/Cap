import type { Input, InputTrack, StreamTargetChunk } from "mediabunny";

const CHUNK_SIZE = 4 * 1024 * 1024;
export const INCOMPLETE = "The MP4 is incomplete. Try a different video.";

export function createMediaOutput(
	StreamTarget: typeof import("mediabunny").StreamTarget,
	format: "mp4" | "webm",
) {
	const incomplete =
		format === "mp4"
			? INCOMPLETE
			: "The WebM is incomplete. Try a different video.";
	const chunks: Blob[] = [];
	const sink = new WritableStream<StreamTargetChunk>({
		write({ data, position }) {
			// Both muxers can rewrite headers in an earlier block when they finish.
			const index = Math.floor(position / CHUNK_SIZE);
			const at = position % CHUNK_SIZE;
			const previous = chunks[index];
			if (at + data.byteLength > CHUNK_SIZE) throw new Error(incomplete);
			if (!at && (!previous || data.byteLength >= previous.size)) {
				chunks[index] = new Blob([data]);
				return;
			}
			const prefix = previous?.slice(0, at) ?? new Blob();
			chunks[index] = new Blob([
				prefix,
				new Uint8Array(at - prefix.size),
				data,
				previous?.slice(at + data.byteLength) ?? new Blob(),
			]);
		},
	});

	return {
		target: new StreamTarget(sink, { chunked: true, chunkSize: CHUNK_SIZE }),
		finish() {
			if (!chunks.length) throw new Error(incomplete);
			for (let i = 0; i < chunks.length - 1; i++) {
				if (chunks[i]?.size !== CHUNK_SIZE) throw new Error(incomplete);
			}
			const blob = new Blob(chunks, { type: `video/${format}` });
			chunks.length = 0;
			return blob;
		},
	};
}

type Range = {
	start: number;
	end?: number;
	videoEnds?: ReadonlyMap<number, number>;
};

async function checkTracks(
	originals: InputTrack[],
	tracks: InputTrack[],
	range: Range,
	signal: AbortSignal,
) {
	let index = 0;
	for (const source of originals) {
		signal.throwIfAborted();
		const start = Math.max(range.start, await source.getFirstTimestamp());
		const end = Math.min(range.end ?? Infinity, await source.computeDuration());
		if (start >= end) continue;
		const track = tracks[index++];
		if (!track) throw new Error(INCOMPLETE);
		const first = await track.getFirstTimestamp();
		const last = await track.computeDuration();
		const repaired = range.videoEnds?.get(source.id);
		const matches = (expected: number) =>
			Math.abs(last - first - (expected - start)) <= 0.2 &&
			Math.abs(last - (expected - range.start)) <= 0.2;
		if (
			!Number.isFinite(start + end + first + last) ||
			last <= first ||
			Math.abs(first - (start - range.start)) > 0.2 ||
			!(matches(end) || (repaired !== undefined && matches(repaired)))
		)
			throw new Error(INCOMPLETE);
	}
	if (index !== tracks.length) throw new Error(INCOMPLETE);
}

export async function checkMp4(
	input: Input,
	file: Blob,
	range: Range,
	signal: AbortSignal,
) {
	const { BlobSource, Input: MediaInput, MP4 } = await import("mediabunny");
	const result = new MediaInput({
		formats: [MP4],
		source: new BlobSource(file),
	});
	try {
		const video = await result.getVideoTracks();
		const audio = await result.getAudioTracks();
		if (!video.length && !audio.length) throw new Error(INCOMPLETE);
		await checkTracks(await input.getVideoTracks(), video, range, signal);
		await checkTracks(await input.getAudioTracks(), audio, range, signal);
	} finally {
		result.dispose();
	}
}
