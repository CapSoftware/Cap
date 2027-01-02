import { db } from "@cap/database";
import {
	comments,
	organizations,
	spaces,
	spaceVideos,
	users,
	videos,
	videoUploads,
} from "@cap/database/schema";
import {
	provideOptionalAuth,
	resolveEffectiveVideoRules,
	Storage,
	VideosPolicy,
} from "@cap/web-backend";
import { Video } from "@cap/web-domain";
import { and, asc, eq, ne } from "drizzle-orm";
import { Effect, Option } from "effect";
import { parseAgentVtt } from "@/lib/agent-api";
import { runPromise } from "@/lib/server";
import {
	renderShareMarkdown,
	type ShareMarkdownComment,
} from "@/lib/share-markdown";
import { getShareVideoUrls } from "@/lib/share-video-metadata";
import {
	resolveForeignShareRedirect,
	resolveRestrictedShareRedirect,
	resolveShareWebUrl,
} from "@/lib/share-web-url";
import { decodeStorageVideo } from "@/lib/video-storage";

export const dynamic = "force-dynamic";

const markdown = (body: string, status = 200) =>
	new Response(body, {
		status,
		headers: {
			"Content-Type": "text/markdown; charset=utf-8",
			"Cache-Control": "private, no-store",
			"X-Robots-Tag": "noindex, nofollow",
		},
	});

const redirectToMarkdown = (shareUrl: string) => {
	const url = new URL(shareUrl);
	url.pathname = `${url.pathname}.md`;
	return new Response(null, {
		status: 307,
		headers: { Location: url.toString(), "Cache-Control": "private, no-store" },
	});
};

const loadVideo = (videoId: Video.VideoId) =>
	db()
		.select({
			video: videos,
			ownerName: users.name,
			organizationSettings: organizations.settings,
			organizationTombstoneAt: organizations.tombstoneAt,
			uploadPhase: videoUploads.phase,
		})
		.from(videos)
		.innerJoin(users, eq(videos.ownerId, users.id))
		.leftJoin(videoUploads, eq(videos.id, videoUploads.videoId))
		.leftJoin(organizations, eq(videos.orgId, organizations.id))
		.where(eq(videos.id, videoId))
		.limit(1);

type LoadedVideo = Awaited<ReturnType<typeof loadVideo>>[number];

const loadRules = async ({ video, organizationSettings }: LoadedVideo) =>
	resolveEffectiveVideoRules({
		videoSettings: video.settings,
		organizationSettings,
		spaces: await db()
			.select({ id: spaces.id, name: spaces.name, settings: spaces.settings })
			.from(spaceVideos)
			.innerJoin(spaces, eq(spaceVideos.spaceId, spaces.id))
			.where(eq(spaceVideos.videoId, video.id)),
	}).settings;

const loadComments = (videoId: Video.VideoId) =>
	db()
		.select({
			id: comments.id,
			type: comments.type,
			content: comments.content,
			timestamp: comments.timestamp,
			mediaKey: comments.mediaKey,
			mediaDuration: comments.mediaDuration,
			parentCommentId: comments.parentCommentId,
			createdAt: comments.createdAt,
			authorName: users.name,
		})
		.from(comments)
		.leftJoin(users, eq(comments.authorId, users.id))
		.where(and(eq(comments.videoId, videoId), ne(comments.type, "emoji")))
		.orderBy(asc(comments.createdAt), asc(comments.id)) as Promise<
		ShareMarkdownComment[]
	>;

const loadCues = (video: LoadedVideo["video"]) =>
	Effect.gen(function* () {
		const [bucket] = yield* Storage.getAccessForVideo(
			decodeStorageVideo(video),
		);
		const vtt = yield* bucket.getObject(
			`${video.ownerId}/${video.id}/transcription.vtt`,
		);
		return Option.isSome(vtt) ? parseAgentVtt(vtt.value) : [];
	}).pipe(
		Effect.tapError(Effect.logError),
		Effect.orElseSucceed(() => []),
		runPromise,
	);

const renderVideo = async (loaded: LoadedVideo, webUrl: string) => {
	const { video } = loaded;
	const settings = await loadRules(loaded);
	const [cues, items] = await Promise.all([
		!settings.disableTranscript && video.transcriptionStatus === "COMPLETE"
			? loadCues(video)
			: [],
		settings.disableComments ? [] : loadComments(video.id),
	]);
	const urls = getShareVideoUrls({
		videoId: video.id,
		sourceType: video.source.type,
		webUrl,
	});
	const isUploading =
		loaded.uploadPhase !== null && loaded.uploadPhase !== "complete";
	return renderShareMarkdown({
		videoId: video.id,
		title: video.name,
		authorName: loaded.ownerName,
		createdAt: video.metadata?.customCreatedAt
			? new Date(video.metadata.customCreatedAt)
			: video.createdAt,
		durationSeconds: video.duration,
		webUrl,
		pageUrl: urls.shareUrl,
		media:
			video.isScreenshot || isUploading
				? null
				: {
						label:
							urls.streamContentType === "video/mp4"
								? "Video (MP4)"
								: "Video (HLS)",
						url: urls.streamUrl,
					},
		transcript: settings.disableTranscript
			? { status: "disabled" }
			: cues.length > 0
				? { status: "available", cues }
				: { status: "none" },
		comments: settings.disableComments
			? { status: "disabled" }
			: { status: "available", items },
	});
};

// Same order and rules as the share page, so this address never shows more:
// the domain check, the view policy, then the organization.
export async function GET(
	request: Request,
	props: RouteContext<"/s/[videoId]/markdown">,
) {
	const videoId = Video.VideoId.make((await props.params).videoId);
	const foreign = await resolveForeignShareRedirect(
		request.headers,
		videoId,
		{},
	);
	if (foreign) return redirectToMarkdown(foreign);

	const [loaded] = await loadVideo(videoId);
	const notFound = () => markdown("# Video not found\n", 404);
	if (!loaded) return notFound();

	const refusal = await Effect.gen(function* () {
		const policy = yield* VideosPolicy;
		yield* policy.canViewLoaded(
			loaded.video,
			Option.fromNullable(loaded.video.password),
		);
		return null;
	}).pipe(
		Effect.catchTags({
			PolicyDenied: () => Effect.succeed("denied" as const),
			VerifyVideoPasswordError: () => Effect.succeed("password" as const),
		}),
		provideOptionalAuth,
		runPromise,
	);
	if (refusal === "denied") {
		const main = await resolveRestrictedShareRedirect(
			request.headers,
			videoId,
			{},
		);
		return main
			? redirectToMarkdown(main)
			: markdown("# This video is restricted\n", 403);
	}
	if (refusal === "password") {
		return markdown(
			"# This video is password protected\n\nOpen its page in a browser and enter the password first.\n",
			403,
		);
	}
	if (loaded.organizationTombstoneAt) return notFound();

	return markdown(
		await renderVideo(loaded, await resolveShareWebUrl(request.headers)),
	);
}
