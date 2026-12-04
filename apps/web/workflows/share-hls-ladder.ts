import { db } from "@cap/database";
import { videos, videoUploads } from "@cap/database/schema";
import { Storage } from "@cap/web-backend/src/Storage/index";
import { resolveRecordingObjectKey } from "@cap/web-backend/src/Storage/recording-output";
import { Video } from "@cap/web-domain";
import { eq } from "drizzle-orm";
import { sleep } from "workflow";
import { start } from "workflow/api";
import {
	isMediaServerConfigured,
	readMediaServerVideoJob,
	startMediaServerVideoJob,
} from "@/lib/media-client";
import { shareHlsPrefix, shareHlsRunPrefix } from "@/lib/share-hls-prefix";
import { decodeStorageVideo } from "@/lib/video-storage";
import { runWorkflowPromise } from "@/lib/workflow-runtime";

interface ShareHlsLadderPayload {
	videoId: string;
	userId: string;
}

// Every ladder lives under a prefix derived from the exact progressive MP4 it
// was encoded from (key + ETag), so its files never change once written.
export const SHARE_HLS_CACHE_CONTROL = "public, max-age=31536000, immutable";
export const SHARE_HLS_MAX_TIER = "1080p";
const SHARE_HLS_VIDEO_TIERS = ["1080p", "720p", "360p"] as const;
const SHARE_HLS_PLAYLIST_CONTENT_TYPE = "application/vnd.apple.mpegurl";
const SHARE_HLS_MEDIA_CONTENT_TYPE = "video/mp4";
// Short clips download as fast as a ladder's first segments do.
const SHARE_HLS_MIN_DURATION_SECONDS = 10;
// Below this short side the media server plans a single rung (the 720p/360p
// midpoint), which gives no adaptation and only caps the MP4's bitrate.
const SHARE_HLS_MIN_SHORT_SIDE = Math.ceil(Math.sqrt(720 * 360));
const SHARE_HLS_PRESIGNED_EXPIRES_SECONDS = 3 * 60 * 60;
const SHARE_HLS_POLL_INTERVAL_MS = 15_000;
const SHARE_HLS_START_RETRY_MS = 30_000;
const SHARE_HLS_START_ATTEMPTS = 40;
const SHARE_HLS_TIMEOUT_MS = 3 * 60 * 60 * 1_000;
const SHARE_HLS_UNREACHABLE_LIMIT = 40;
// A ladder whose source was replaced while it encoded is encoded once more.
const SHARE_HLS_MAX_RUNS = 2;
// An edit or upload in progress fences the video's source; the ladder waits
// for it to finish before it is recorded.
const SHARE_HLS_BUSY_RETRY_MS = 60_000;
const SHARE_HLS_BUSY_CHECKS = 60;
// The media server spends at most 120 s publishing loudness-levelled audio
// after a recording completes; wait it out so the ladder carries that audio.
const AUDIO_LEVEL_SETTLE_CHECKS = 10;
const AUDIO_LEVEL_SETTLE_INTERVAL_MS = 15_000;
const AUDIO_LEVEL_MIN_SECONDS = 3;
const AUDIO_LEVEL_MAX_SECONDS = 900;

type VideoRow = typeof videos.$inferSelect;

export interface ShareHlsLadderSource {
	sourceKey: string;
	sourceIdentity: string;
	sourcePrefix: string;
}

export interface ShareHlsLadderTarget extends ShareHlsLadderSource {
	masterKey: string;
}

type ShareHlsLadderPlan =
	| { status: "skip" }
	| { status: "wait" }
	| ({ status: "ready" } & ShareHlsLadderSource);

type ShareHlsLadderStart =
	| { status: "started"; jobId: string; masterKey: string }
	| { status: "retry" }
	| { status: "skip" };

type ShareHlsLadderJob = "running" | "complete" | "failed" | "unreachable";

export type ShareHlsLadderResult =
	| { status: "published"; hlsMasterKey: string }
	| { status: "skipped" }
	| { status: "failed" };

export function shareHlsUploadFiles(): [name: string, contentType: string][] {
	return [
		["master.m3u8", SHARE_HLS_PLAYLIST_CONTENT_TYPE],
		["audio.m3u8", SHARE_HLS_PLAYLIST_CONTENT_TYPE],
		["audio.m4s", SHARE_HLS_MEDIA_CONTENT_TYPE],
		...SHARE_HLS_VIDEO_TIERS.flatMap((tier): [string, string][] => [
			[`${tier}.m3u8`, SHARE_HLS_PLAYLIST_CONTENT_TYPE],
			[`${tier}.m4s`, SHARE_HLS_MEDIA_CONTENT_TYPE],
		]),
	];
}

function playbackSourceKey(video: VideoRow): string | undefined {
	if (video.source.type !== "desktopMP4" && video.source.type !== "webMP4")
		return undefined;
	return resolveRecordingObjectKey(
		video,
		`${video.ownerId}/${video.id}/result.mp4`,
	);
}

function mayStillLevelAudio(video: VideoRow): boolean {
	return (
		!Video.getAudioLevelOutputKey(video) &&
		typeof video.duration === "number" &&
		video.duration >= AUDIO_LEVEL_MIN_SECONDS &&
		video.duration <= AUDIO_LEVEL_MAX_SECONDS
	);
}

async function readVideo(videoId: string): Promise<VideoRow | undefined> {
	const [video] = await db()
		.select()
		.from(videos)
		.where(eq(videos.id, Video.VideoId.make(videoId)));
	return video;
}

async function readSourceIdentity(
	video: VideoRow,
	sourceKey: string,
): Promise<string | null> {
	const [bucket] = await Storage.getAccessForVideo(decodeStorageVideo(video), {
		resolvePublishedOutput: false,
	}).pipe(runWorkflowPromise);
	if (bucket.provider !== "s3") return null;
	const head = await bucket
		.headObject(sourceKey)
		.pipe(runWorkflowPromise)
		.catch(() => null);
	return head?.ETag ? head.ETag.replaceAll('"', "") : null;
}

/**
 * Starts the share-page ABR ladder for a finished MP4 without holding up the
 * caller. The progressive MP4 stays the playback source until a complete
 * ladder is recorded in `source.hlsMasterKey`.
 */
export async function queueShareHlsLadder(
	videoId: string,
	userId: string,
): Promise<void> {
	"use step";

	if (!isMediaServerConfigured()) return;
	try {
		await start(shareHlsLadderWorkflow, [{ videoId, userId }]);
	} catch (error) {
		console.warn("[share-hls] Could not queue ladder generation", {
			videoId,
			error,
		});
	}
}

export async function shareHlsLadderWorkflow(
	payload: ShareHlsLadderPayload,
): Promise<ShareHlsLadderResult> {
	"use workflow";

	const { videoId, userId } = payload;
	for (let run = 0; run < SHARE_HLS_MAX_RUNS; run++) {
		let plan = await planShareHlsLadder(videoId, userId, run === 0);
		for (
			let check = 1;
			plan.status === "wait" && check <= AUDIO_LEVEL_SETTLE_CHECKS;
			check++
		) {
			await sleep(AUDIO_LEVEL_SETTLE_INTERVAL_MS);
			plan = await planShareHlsLadder(
				videoId,
				userId,
				check < AUDIO_LEVEL_SETTLE_CHECKS,
			);
		}
		if (plan.status !== "ready") return { status: "skipped" };
		const source: ShareHlsLadderSource = {
			sourceKey: plan.sourceKey,
			sourceIdentity: plan.sourceIdentity,
			sourcePrefix: plan.sourcePrefix,
		};

		let started: ShareHlsLadderStart = { status: "retry" };
		for (let attempt = 0; attempt < SHARE_HLS_START_ATTEMPTS; attempt++) {
			started = await startShareHlsLadder(videoId, userId, source);
			if (started.status !== "retry") break;
			await sleep(SHARE_HLS_START_RETRY_MS);
		}
		if (started.status !== "started") return { status: "skipped" };
		const target: ShareHlsLadderTarget = {
			...source,
			masterKey: started.masterKey,
		};

		const job = await waitForShareHlsLadder(videoId, started.jobId);
		if (job !== "complete") return { status: "failed" };

		let persisted = await persistShareHlsLadder(videoId, target);
		let waitedForUpload = false;
		for (
			let check = 0;
			persisted === "busy" && check < SHARE_HLS_BUSY_CHECKS;
			check++
		) {
			waitedForUpload = true;
			await sleep(SHARE_HLS_BUSY_RETRY_MS);
			persisted = await persistShareHlsLadder(videoId, target);
		}
		if (persisted === "published")
			return { status: "published", hlsMasterKey: target.masterKey };
		// An edit or upload that replaced the MP4 queues its own ladder.
		if (persisted !== "stale" || waitedForUpload) return { status: "skipped" };
	}
	return { status: "skipped" };
}

async function waitForShareHlsLadder(
	videoId: string,
	jobId: string,
): Promise<"complete" | "failed"> {
	const deadline = Date.now() + SHARE_HLS_TIMEOUT_MS;
	let unreachable = 0;
	while (Date.now() < deadline) {
		await sleep(SHARE_HLS_POLL_INTERVAL_MS);
		const status = await readShareHlsLadderJob(videoId, jobId);
		if (status === "complete" || status === "failed") return status;
		if (status === "unreachable") {
			unreachable++;
			if (unreachable >= SHARE_HLS_UNREACHABLE_LIMIT) return "failed";
		} else {
			unreachable = 0;
		}
	}
	return "failed";
}

async function planShareHlsLadder(
	videoId: string,
	userId: string,
	mayWaitForAudioLevels: boolean,
): Promise<ShareHlsLadderPlan> {
	"use step";

	const video = await readVideo(videoId);
	if (!video || video.ownerId !== userId) return { status: "skip" };
	const sourceKey = playbackSourceKey(video);
	if (!sourceKey) return { status: "skip" };
	if (
		typeof video.duration === "number" &&
		video.duration < SHARE_HLS_MIN_DURATION_SECONDS
	)
		return { status: "skip" };
	if (
		typeof video.width === "number" &&
		typeof video.height === "number" &&
		video.width > 0 &&
		video.height > 0 &&
		Math.min(video.width, video.height) < SHARE_HLS_MIN_SHORT_SIDE
	)
		return { status: "skip" };
	if (mayWaitForAudioLevels && mayStillLevelAudio(video))
		return { status: "wait" };

	const sourceIdentity = await readSourceIdentity(video, sourceKey);
	if (!sourceIdentity) return { status: "skip" };
	const sourcePrefix = shareHlsPrefix(
		video.ownerId,
		video.id,
		sourceKey,
		sourceIdentity,
	);
	if (
		"hlsMasterKey" in video.source &&
		video.source.hlsMasterKey?.startsWith(sourcePrefix)
	)
		return { status: "skip" };
	return { status: "ready", sourceKey, sourceIdentity, sourcePrefix };
}

async function startShareHlsLadder(
	videoId: string,
	userId: string,
	source: ShareHlsLadderSource,
): Promise<ShareHlsLadderStart> {
	"use step";

	const video = await readVideo(videoId);
	if (
		!video ||
		video.ownerId !== userId ||
		playbackSourceKey(video) !== source.sourceKey
	)
		return { status: "skip" };

	const [bucket] = await Storage.getAccessForVideo(decodeStorageVideo(video), {
		resolvePublishedOutput: false,
	}).pipe(runWorkflowPromise);
	// Every start writes under its own prefix: a start refused by a proxy may
	// still be running, and it must never share files with the next one.
	const prefix = shareHlsRunPrefix(source.sourcePrefix);
	const [videoUrl, ...uploads] = await Promise.all([
		bucket
			.getInternalSignedObjectUrl(source.sourceKey, {
				expiresIn: SHARE_HLS_PRESIGNED_EXPIRES_SECONDS,
			})
			.pipe(runWorkflowPromise),
		...shareHlsUploadFiles().map(async ([name, contentType]) => {
			const url = await bucket
				.getInternalPresignedPutUrl(
					`${prefix}${name}`,
					{
						ContentType: contentType,
						CacheControl: SHARE_HLS_CACHE_CONTROL,
					},
					{ expiresIn: SHARE_HLS_PRESIGNED_EXPIRES_SECONDS },
				)
				.pipe(runWorkflowPromise);
			return [name, url] as const;
		}),
	]);

	const started = await startMediaServerVideoJob("/video/ladder", {
		videoId,
		userId,
		videoUrl,
		inputExtension: ".mp4",
		maxTier: SHARE_HLS_MAX_TIER,
		priority: "bulk",
		includeAudio: true,
		uploads: Object.fromEntries(uploads),
		cacheControl: SHARE_HLS_CACHE_CONTROL,
	});
	if (started.status === "started")
		return {
			status: "started",
			jobId: started.jobId,
			masterKey: `${prefix}master.m3u8`,
		};
	// Only a start the server certainly refused is sent again. An unconfirmed
	// start may be running, and a second job would write the same files.
	if (started.status === "busy" || started.status === "unreachable")
		return { status: "retry" };
	console.warn("[share-hls] Media server did not accept the ladder", {
		videoId,
		status: started.status,
	});
	return { status: "skip" };
}

async function readShareHlsLadderJob(
	videoId: string,
	jobId: string,
): Promise<ShareHlsLadderJob> {
	"use step";

	const status = await readMediaServerVideoJob(jobId, videoId);
	if (status.status === "running") return "running";
	if (status.status === "unreachable") return "unreachable";
	if (status.status === "finished" && status.progress.phase === "complete")
		return "complete";
	return "failed";
}

async function persistShareHlsLadder(
	videoId: string,
	target: ShareHlsLadderTarget,
): Promise<"published" | "stale" | "busy" | "gone"> {
	"use step";

	return await db().transaction(async (tx) => {
		const [video] = await tx
			.select()
			.from(videos)
			.where(eq(videos.id, Video.VideoId.make(videoId)))
			.for("update");
		if (!video) return "gone";
		if (video.source.type !== "desktopMP4" && video.source.type !== "webMP4")
			return "gone";
		// An edit checks that the source it started from is unchanged, so the
		// source is left alone while an edit or upload holds the video.
		const [upload] = await tx
			.select({ videoId: videoUploads.videoId })
			.from(videoUploads)
			.where(eq(videoUploads.videoId, Video.VideoId.make(videoId)));
		if (upload) return "busy";
		// The MP4 was replaced or levelled while the ladder encoded: publishing
		// it would play different pictures or audio than the MP4 does.
		if (
			playbackSourceKey(video) !== target.sourceKey ||
			(await readSourceIdentity(video, target.sourceKey)) !==
				target.sourceIdentity
		)
			return "stale";
		await tx
			.update(videos)
			.set({ source: { ...video.source, hlsMasterKey: target.masterKey } })
			.where(eq(videos.id, Video.VideoId.make(videoId)));
		return "published";
	});
}
