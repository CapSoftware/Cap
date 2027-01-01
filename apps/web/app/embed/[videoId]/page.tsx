import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import {
	organizations,
	sharedVideos,
	spaces,
	spaceVideos,
	users,
	videos,
	videoUploads,
} from "@cap/database/schema";
import type { VideoMetadata } from "@cap/database/types";
import { buildEnv } from "@cap/env";
import { Logo } from "@cap/ui";
import { userIsPro } from "@cap/utils";
import {
	ImageUploads,
	provideOptionalAuth,
	resolveEffectiveVideoRules,
	VideosPolicy,
} from "@cap/web-backend";
import {
	getCustomThumbnailKey,
	getCustomThumbnailVersion,
} from "@cap/web-backend/src/Storage/custom-thumbnail";
import { type Organisation, Video } from "@cap/web-domain";
import { and, eq, isNull, sql } from "drizzle-orm";
import { Effect, Exit, Option } from "effect";
import type { Metadata } from "next";
import { headers } from "next/headers";
import Link from "next/link";
import { notFound } from "next/navigation";
import { after } from "next/server";
import { cache } from "react";
import { preconnect, preload } from "react-dom";
import { type EmbedOptions, parseEmbedOptions } from "@/lib/embed-options";
import { isVideoOverFreePlanDuration } from "@/lib/free-plan-measure";
import {
	firstViewDecision,
	measureFreePlanObjectIfNeeded,
} from "@/lib/free-plan-measure-probe";
import {
	getPendingLoomProcessing,
	startDeferredLoomProcessing,
} from "@/lib/loom-deferred-processing";
import { resolveDefaultPlaybackSpeed } from "@/lib/playback-speed";
import { getPlayerBrand } from "@/lib/player-brand";
import * as EffectRuntime from "@/lib/server";
import { getSharePageBranding } from "@/lib/share-branding";
import { resolveShareCallToAction } from "@/lib/share-call-to-action";
import {
	canStartPlaybackInHtml,
	getCustomThumbnailUrl,
	getSharePlaybackSource,
} from "@/lib/share-playback";
import { buildShareVideoMetadata } from "@/lib/share-video-metadata";
import { isVideoOverShareableLinkLimit } from "@/lib/shareable-link-quota";
import { reopenSkippedTranscription, transcribeVideo } from "@/lib/transcribe";
import { withoutCreatorClient } from "@/lib/viewer-video-metadata";
import { isAiGenerationEnabled } from "@/utils/flags";
import { EmbedVideo } from "./_components/EmbedVideo";
import { PasswordOverlay } from "./_components/PasswordOverlay";

const selectEmbedVideoRow = (videoId: Video.VideoId) =>
	db()
		.select({
			id: videos.id,
			name: videos.name,
			ownerId: videos.ownerId,
			orgId: videos.orgId,
			settings: videos.settings,
			createdAt: videos.createdAt,
			effectiveCreatedAt: videos.effectiveCreatedAt,
			updatedAt: videos.updatedAt,
			bucket: videos.bucket,
			storageIntegrationId: videos.storageIntegrationId,
			metadata: videos.metadata,
			public: videos.public,
			videoStartTime: videos.videoStartTime,
			audioStartTime: videos.audioStartTime,
			awsRegion: videos.awsRegion,
			awsBucket: videos.awsBucket,
			xStreamInfo: videos.xStreamInfo,
			jobId: videos.jobId,
			jobStatus: videos.jobStatus,
			isScreenshot: videos.isScreenshot,
			skipProcessing: videos.skipProcessing,
			transcriptionStatus: videos.transcriptionStatus,
			source: videos.source,
			folderId: videos.folderId,
			width: videos.width,
			height: videos.height,
			duration: videos.duration,
			fps: videos.fps,
			firstViewEmailSentAt: videos.firstViewEmailSentAt,
			password: videos.password,
			sharedOrganization: {
				organizationId: sharedVideos.organizationId,
			},
			orgSettings: organizations.settings,
			organizationName: organizations.name,
			organizationIconUrl: organizations.iconUrl,
			shareableLinkIconUrl: organizations.shareableLinkIconUrl,
			organizationMetadata: organizations.metadata,
			hasActiveUpload:
				sql`${videoUploads.videoId} IS NOT NULL AND ${videos.isScreenshot} = false`.mapWith(
					Boolean,
				),
		})
		.from(videos)
		.leftJoin(sharedVideos, eq(videos.id, sharedVideos.videoId))
		.leftJoin(videoUploads, eq(videos.id, videoUploads.videoId))
		.leftJoin(organizations, eq(videos.orgId, organizations.id))
		.where(and(eq(videos.id, videoId), isNull(organizations.tombstoneAt)));

const getEmbedVideoAccessExit = cache((videoId: Video.VideoId) =>
	Effect.gen(function* () {
		const videosPolicy = yield* VideosPolicy;
		const [row] = yield* Effect.promise(() => selectEmbedVideoRow(videoId));
		if (!row) return Option.none();

		const { password, ...video } = row;
		yield* videosPolicy.canViewLoaded(
			{
				id: row.id,
				ownerId: row.ownerId,
				orgId: row.orgId,
				public: row.public,
			},
			Option.fromNullable(password),
		);
		return Option.some(withoutCreatorClient(video));
	}).pipe(provideOptionalAuth, EffectRuntime.runPromiseExit),
);

const resumeExit = <A, E>(exit: Exit.Exit<A, E>): Effect.Effect<A, E> =>
	Exit.isSuccess(exit)
		? Effect.succeed(exit.value)
		: Effect.failCause(exit.cause);

const loadEmbedVideo = (videoId: Video.VideoId) =>
	Effect.promise(() => getEmbedVideoAccessExit(videoId)).pipe(
		Effect.flatMap((exit) => resumeExit(exit)),
	);

export async function generateMetadata(
	props: PageProps<"/embed/[videoId]">,
): Promise<Metadata> {
	const params = await props.params;
	const videoId = params.videoId as Video.VideoId;

	return Effect.gen(function* () {
		const video = yield* loadEmbedVideo(videoId);
		return Option.match(video, {
			onNone: () => notFound(),
			onSome: (video) => ({
				...buildShareVideoMetadata({
					videoId,
					name: video.name,
					sourceType: video.source.type,
					width: video.width ?? null,
					height: video.height ?? null,
					webUrl: buildEnv.NEXT_PUBLIC_WEB_URL,
					thumbnailVersion: getCustomThumbnailVersion(video.metadata),
				}),
				robots: "index, follow",
			}),
		});
	}).pipe(
		Effect.catchTags({
			PolicyDenied: () =>
				Effect.succeed({
					title: "Cap: This video is private",
					description: "This video is private and cannot be shared.",
					robots: "noindex, nofollow",
				}),
			VerifyVideoPasswordError: () =>
				Effect.succeed({
					title: "Cap: Password Protected Video",
					description: "This video is password protected.",
					robots: "noindex, nofollow",
				}),
		}),
		EffectRuntime.runPromise,
	);
}

const renderEmbedPolicyDenied = () =>
	Effect.succeed(
		<div className="flex flex-col justify-center items-center min-h-screen text-center text-white bg-black">
			<h1 className="mb-4 text-2xl font-bold">This video is private</h1>
			<p className="text-gray-400">
				If you own this video, please <Link href="/login">sign in</Link> to
				manage sharing.
			</p>
		</div>,
	);

const renderNoSuchElement = () => Effect.sync(() => notFound());

export default async function EmbedVideoPage(
	props: PageProps<"/embed/[videoId]">,
) {
	const [params, searchParams] = await Promise.all([
		props.params,
		props.searchParams,
	]);
	const videoId = params.videoId as Video.VideoId;
	const minimal = searchParams.slack === "true";
	// `?t=` mirrors the share page, so an embed snippet copied "at 1:23" opens
	// there too. Repeated params arrive as an array; the parser takes the first.
	const embedOptions = parseEmbedOptions(searchParams);

	return loadEmbedVideo(videoId).pipe(
		Effect.flatten,
		Effect.map((video) => ({ needsPassword: false, video }) as const),
		Effect.catchTag("VerifyVideoPasswordError", () =>
			Effect.succeed({ needsPassword: true } as const),
		),
		Effect.map((data) => (
			<div
				key={videoId}
				className={
					minimal
						? "h-screen overflow-hidden bg-black"
						: "min-h-screen bg-black"
				}
			>
				<PasswordOverlay isOpen={data.needsPassword} videoId={videoId} />
				{!data.needsPassword && (
					<EmbedContent
						video={data.video}
						options={embedOptions}
						minimal={minimal}
					/>
				)}
			</div>
		)),
		Effect.catchTags({
			PolicyDenied: renderEmbedPolicyDenied,
			NoSuchElementException: renderNoSuchElement,
		}),
		EffectRuntime.runPromise,
	);
}

const SERVER_PLAYBACK_WAIT_MS = 50;

function resolveWithinAfter<T>(
	promise: Promise<T>,
	criticalPath: Promise<unknown>,
	ms: number,
): Promise<T | null> {
	const settled = promise.then(
		(value) => value,
		() => null,
	);
	return criticalPath.then(
		() =>
			new Promise<T | null>((resolve) => {
				const timer = setTimeout(() => resolve(null), ms);
				settled.then((value) => {
					clearTimeout(timer);
					resolve(value);
				});
			}),
	);
}

function playbackUrlOrigin(url: string | null) {
	if (!url) return null;
	try {
		return new URL(url).origin;
	} catch {
		return null;
	}
}

async function EmbedContent({
	video: { organizationMetadata, ...video },
	options,
	minimal,
}: {
	video: Omit<typeof videos.$inferSelect, "password" | "archivedAt"> & {
		sharedOrganization: { organizationId: Organisation.OrganisationId } | null;
		hasActiveUpload: boolean | undefined;
		orgSettings?: (typeof organizations.$inferSelect)["settings"] | null;
		organizationName: (typeof organizations.$inferSelect)["name"] | null;
		organizationIconUrl: (typeof organizations.$inferSelect)["iconUrl"];
		shareableLinkIconUrl: (typeof organizations.$inferSelect)["shareableLinkIconUrl"];
		organizationMetadata:
			| (typeof organizations.$inferSelect)["metadata"]
			| null;
	};
	options: EmbedOptions;
	minimal: boolean;
}) {
	if (video.isScreenshot === true) {
		return (
			<div className="flex justify-center items-center min-h-screen text-white bg-black">
				<p>Screenshots cannot be embedded</p>
			</div>
		);
	}

	const headersPromise = headers();
	const [user, sharedSpaces, [videoOwner]] = await Promise.all([
		getCurrentUser(),
		db()
			.select({
				id: spaces.id,
				name: spaces.name,
				settings: spaces.settings,
				hasPassword: sql`${spaces.password} IS NOT NULL`.mapWith(Boolean),
			})
			.from(spaceVideos)
			.innerJoin(spaces, eq(spaceVideos.spaceId, spaces.id))
			.where(eq(spaceVideos.videoId, video.id)),
		db()
			.select({
				email: users.email,
				stripeSubscriptionStatus: users.stripeSubscriptionStatus,
				thirdPartyStripeSubscriptionId: users.thirdPartyStripeSubscriptionId,
				name: users.name,
				image: users.image,
			})
			.from(users)
			.where(eq(users.id, video.ownerId))
			.limit(1),
	]);

	const rules = resolveEffectiveVideoRules({
		videoSettings: video.settings,
		organizationSettings: video.orgSettings,
		spaces: sharedSpaces,
	});
	const ownerIsProUser = videoOwner ? userIsPro(videoOwner) : false;
	const shouldTranscribe =
		!rules.settings.disableTranscript &&
		video.transcriptionStatus !== "COMPLETE" &&
		video.transcriptionStatus !== "PROCESSING" &&
		video.transcriptionStatus !== "NO_AUDIO" &&
		video.transcriptionStatus !== "ERROR";
	if (shouldTranscribe) {
		after(async () => {
			try {
				const enabled = videoOwner
					? await isAiGenerationEnabled(videoOwner)
					: false;
				if (video.transcriptionStatus === "SKIPPED")
					await reopenSkippedTranscription(video.id);
				await transcribeVideo(video.id, video.ownerId, enabled);
			} catch (error) {
				console.error(
					`[EmbedVideoPage] Error transcribing video ${video.id}:`,
					error,
				);
			}
		});
	}
	const currentMetadata = (video.metadata as VideoMetadata) || {};
	let initialAiData = null;
	if (
		currentMetadata.summary ||
		currentMetadata.chapters ||
		currentMetadata.aiTitle
	) {
		initialAiData = {
			title: currentMetadata.aiTitle || null,
			summary: currentMetadata.summary || null,
			chapters: currentMetadata.chapters || null,
		};
	}
	const deferredLoomRawFileKey = video.hasActiveUpload
		? null
		: getPendingLoomProcessing(currentMetadata, video.ownerId, video.id);
	if (deferredLoomRawFileKey) {
		const rawFileKey = deferredLoomRawFileKey;
		after(() =>
			startDeferredLoomProcessing({
				videoId: video.id,
				ownerId: video.ownerId,
				bucketId: video.bucket,
				rawFileKey,
			}).catch((error) => {
				console.error(
					`[EmbedVideoPage] Error starting deferred processing for ${video.id}:`,
					error,
				);
			}),
		);
	}

	// Same quota gate as the share page, so embeds are not a loophole around
	// it. Fail-open: a broken count must never take the embed down.
	const overShareLimitPromise = ownerIsProUser
		? Promise.resolve(false)
		: isVideoOverShareableLinkLimit({
				id: video.id,
				ownerId: video.ownerId,
				createdAt: video.createdAt,
				isScreenshot: video.isScreenshot,
			}).catch((error) => {
				console.error(
					`[EmbedVideoPage] Shareable link quota check failed for ${video.id}:`,
					error,
				);
				return false;
			});
	const overDurationLimitPromise = ownerIsProUser
		? Promise.resolve(false)
		: isVideoOverFreePlanDuration({
				id: video.id,
				ownerId: video.ownerId,
				orgId: video.orgId,
				metadata: video.metadata,
			}).catch((error) => {
				console.error(
					`[EmbedVideoPage] Free plan duration check failed for ${video.id}:`,
					error,
				);
				return false;
			});
	const canStartInHtmlPromise = headersPromise.then((value) =>
		canStartPlaybackInHtml(value.get("user-agent")),
	);

	const [overShareLimit, overDurationLimit, canStartInHtml] = await Promise.all(
		[
			overShareLimitPromise,
			overDurationLimitPromise,

			canStartInHtmlPromise,
		],
	);

	const firstView =
		overShareLimit ||
		overDurationLimit ||
		ownerIsProUser ||
		user?.id === video.ownerId
			? "play"
			: await embedFirstViewDecision(video);

	if (firstView === "pending") {
		return (
			<div className="flex flex-col gap-3 justify-center items-center px-6 min-h-screen text-center bg-black">
				<meta httpEquiv="refresh" content="3" />
				<Logo className="w-auto h-7" white />
				<p className="text-sm text-white/60">Preparing video…</p>
			</div>
		);
	}

	if (overShareLimit || overDurationLimit || firstView === "held") {
		return (
			<div className="flex flex-col gap-3 justify-center items-center px-6 min-h-screen text-center bg-black">
				<Logo className="w-auto h-7" white />
				<h1 className="text-lg font-semibold text-white">
					This video is over its free limit
				</h1>
				<p className="max-w-sm text-sm leading-relaxed text-white/60">
					{overShareLimit
						? `The owner of this video has used all ${Video.FREE_PLAN_SHAREABLE_LINKS_PER_MONTH} shareable links included with Cap's free plan this month. As soon as they upgrade to Cap Pro, this video will be instantly viewable.`
						: `This video is longer than the ${Video.FREE_PLAN_MAX_RECORDING_SECONDS / 60} minutes Cap's free plan shares. As soon as the owner upgrades to Cap Pro, it will be instantly viewable.`}
				</p>
				<a
					href={`${buildEnv.NEXT_PUBLIC_WEB_URL}/s/${video.id}`}
					target="_blank"
					rel="noreferrer"
					className="mt-2 rounded-full border border-gray-5 bg-gray-3 px-5 py-2 text-sm font-medium text-gray-12 transition-colors hover:bg-gray-6"
				>
					Open on Cap
				</a>
			</div>
		);
	}

	const playbackVideo = { ...video, owner: { id: video.ownerId } };
	const initialPlaybackSourcePromise =
		!video.hasActiveUpload &&
		(video.source.type === "desktopMP4" || video.source.type === "webMP4")
			? getSharePlaybackSource(playbackVideo).then((source) => {
					if (source && !ownerIsProUser)
						measureFreePlanObjectIfNeeded(
							{
								id: video.id,
								createdAt: video.createdAt,
								metadata: video.metadata,
							},
							source.key,
						);
					return source;
				})
			: undefined;
	const initialPlaybackUrlPromise = initialPlaybackSourcePromise?.then(
		(source) => source?.url ?? null,
	);
	const posterKey = getCustomThumbnailKey(video);
	const posterUrlPromise = posterKey
		? getCustomThumbnailUrl(playbackVideo, posterKey)
		: Promise.resolve(null);
	const ownerImageUrlPromise = Effect.gen(function* () {
		const imageUploads = yield* ImageUploads;
		return yield* Option.fromNullable(videoOwner?.image).pipe(
			Option.map(imageUploads.resolveImageUrl),
			Effect.transposeOption,
			Effect.map(Option.getOrNull),
		);
	}).pipe(EffectRuntime.runPromise);
	const brandingPromise = Effect.gen(function* () {
		const brandingInput = {
			owner: { isPro: ownerIsProUser },
			orgSettings: video.orgSettings,
			organizationName: video.organizationName,
		};
		const icon = video.orgSettings?.shareableLinkUseOrganizationIcon
			? video.organizationIconUrl
			: video.shareableLinkIconUrl;

		if (!ownerIsProUser || !icon || minimal || !options.showBranding) {
			return getSharePageBranding(brandingInput);
		}

		const imageUploads = yield* ImageUploads;
		const imageUrl = yield* imageUploads.resolveImageUrl(icon);

		return getSharePageBranding({
			...brandingInput,
			organizationIconUrl: imageUrl,
			shareableLinkIconUrl: imageUrl,
		});
	}).pipe(EffectRuntime.runPromise);
	const criticalAssetsPromise = Promise.all([
		ownerImageUrlPromise,
		brandingPromise,
		posterUrlPromise,
	]);
	// Autoplay waits for the player, which sets the speed and the start time and
	// tells the page around the embed that the film plays.
	const canUseServerPlayback =
		buildEnv.NEXT_PUBLIC_IS_CAP === "true" &&
		!video.bucket &&
		!video.storageIntegrationId &&
		canStartInHtml &&
		!options.autoplay;
	const earlyPlaybackSourcePromise =
		canUseServerPlayback && initialPlaybackSourcePromise
			? resolveWithinAfter(
					initialPlaybackSourcePromise,
					criticalAssetsPromise,
					SERVER_PLAYBACK_WAIT_MS,
				)
			: Promise.resolve(null);

	const [[ownerImageUrl, branding, posterUrl], playbackSource] =
		await Promise.all([criticalAssetsPromise, earlyPlaybackSourcePromise]);

	if (posterUrl) {
		preload(posterUrl, { as: "image", fetchPriority: "high" });
	}

	const playerBrand = getPlayerBrand({
		ownerIsPro: ownerIsProUser,
		organizationMetadata,
	});
	const serverPlaybackUrl = playbackSource?.defaultStorage
		? playbackSource.url
		: null;
	const mediaOrigin = playbackUrlOrigin(serverPlaybackUrl);
	if (mediaOrigin) preconnect(mediaOrigin, { crossOrigin: "anonymous" });

	const {
		orgSettings: _orgSettings,
		organizationName: _organizationName,
		organizationIconUrl: _organizationIconUrl,
		shareableLinkIconUrl: _shareableLinkIconUrl,
		sharedOrganization: _sharedOrganization,
		...embedData
	} = video;

	return (
		<EmbedVideo
			data={embedData}
			branding={ownerIsProUser && !options.showBranding ? null : branding}
			posterUrl={posterUrl}
			initialPlaybackUrl={initialPlaybackUrlPromise}
			serverPlaybackUrl={serverPlaybackUrl}
			playerBrand={playerBrand}
			user={user}
			chapters={
				rules.settings.disableChapters ? [] : initialAiData?.chapters || []
			}
			ownerName={videoOwner?.name || null}
			ownerImageUrl={ownerImageUrl}
			autoplay={options.autoplay}
			muted={options.muted}
			startTime={options.startTime}
			minimal={minimal}
			showTitle={options.showTitle}
			showOwner={options.showOwner}
			defaultPlaybackSpeed={resolveDefaultPlaybackSpeed(
				video.settings?.defaultPlaybackSpeed,
				video.orgSettings?.defaultPlaybackSpeed,
			)}
			viewerSettings={rules.settings}
			showPlaybackStatusBadge={user?.id === video.ownerId}
			callToAction={
				ownerIsProUser && !minimal
					? resolveShareCallToAction({
							videoSettings: video.settings,
							organizationSettings: video.orgSettings,
							videoCreatedAt: video.createdAt,
						}).callToAction
					: null
			}
		/>
	);
}

async function embedFirstViewDecision(video: {
	id: Video.VideoId;
	ownerId: string;
	createdAt: Date;
	isScreenshot: boolean;
	hasActiveUpload?: boolean;
	metadata: object | null;
	source: { type: string; outputKey?: string };
}) {
	try {
		if (
			video.isScreenshot ||
			video.hasActiveUpload ||
			(video.source.type !== "desktopMP4" && video.source.type !== "webMP4")
		)
			return "play";
		return await firstViewDecision(
			{ id: video.id, createdAt: video.createdAt, metadata: video.metadata },
			Video.getAudioLevelOutputKey(video) ??
				Video.getRetainedRecordingOutputKey(
					video.ownerId,
					video.id,
					video.source.outputKey,
				) ??
				`${video.ownerId}/${video.id}/result.mp4`,
		);
	} catch (error) {
		console.error("[EmbedVideoPage] Free plan first view check failed:", error);
		return "play";
	}
}
