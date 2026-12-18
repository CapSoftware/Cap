import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import {
	comments,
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
	Videos,
	VideosPolicy,
} from "@cap/web-backend";
import {
	getCustomThumbnailKey,
	getCustomThumbnailVersion,
} from "@cap/web-backend/src/Storage/custom-thumbnail";
import { type Organisation, Policy, Video } from "@cap/web-domain";
import { and, eq, isNull, sql } from "drizzle-orm";
import { Effect, Option } from "effect";
import type { Metadata } from "next";
import Link from "next/link";
import { notFound } from "next/navigation";
import { after } from "next/server";
import { type EmbedOptions, parseEmbedOptions } from "@/lib/embed-options";
import { isVideoOverFreePlanDuration } from "@/lib/free-plan-measure";
import { firstViewDecision } from "@/lib/free-plan-measure-probe";
import {
	getPendingLoomProcessing,
	startDeferredLoomProcessing,
} from "@/lib/loom-deferred-processing";
import { resolveDefaultPlaybackSpeed } from "@/lib/playback-speed";
import { getPlayerBrand } from "@/lib/player-brand";
import * as EffectRuntime from "@/lib/server";
import { getSharePageBranding } from "@/lib/share-branding";
import { resolveShareCallToAction } from "@/lib/share-call-to-action";
import { getCustomThumbnailUrl } from "@/lib/share-playback";
import { buildShareVideoMetadata } from "@/lib/share-video-metadata";
import { isVideoOverShareableLinkLimit } from "@/lib/shareable-link-quota";
import { transcribeVideo } from "@/lib/transcribe";
import { withoutCreatorClient } from "@/lib/viewer-video-metadata";
import { isAiGenerationEnabled } from "@/utils/flags";
import { EmbedVideo } from "./_components/EmbedVideo";
import { PasswordOverlay } from "./_components/PasswordOverlay";

export async function generateMetadata(
	props: PageProps<"/embed/[videoId]">,
): Promise<Metadata> {
	const params = await props.params;
	const videoId = params.videoId as Video.VideoId;

	return Effect.flatMap(Videos, (v) => v.getByIdForViewing(videoId)).pipe(
		Effect.map(
			Option.match({
				onNone: () => notFound(),
				onSome: ([video]) => ({
					...buildShareVideoMetadata({
						videoId,
						name: video.name,
						sourceType: video.source.type,
						width: Option.getOrNull(video.width),
						height: Option.getOrNull(video.height),
						webUrl: buildEnv.NEXT_PUBLIC_WEB_URL,
						thumbnailVersion: getCustomThumbnailVersion(
							Option.getOrNull(video.metadata),
						),
					}),
					robots: "index, follow",
				}),
			}),
		),
		Effect.catchTags({
			PolicyDenied: (error) =>
				Effect.succeed(
					error.reason === Video.LINK_EXPIRED_POLICY_REASON
						? {
								title: "Cap: This link has expired",
								description: "This shareable link has expired.",
								robots: "noindex, nofollow",
							}
						: {
								title: "Cap: This video is private",
								description: "This video is private and cannot be shared.",
								robots: "noindex, nofollow",
							},
				),
			VerifyVideoPasswordError: () =>
				Effect.succeed({
					title: "Cap: Password Protected Video",
					description: "This video is password protected.",
					robots: "noindex, nofollow",
				}),
		}),
		provideOptionalAuth,
		EffectRuntime.runPromise,
	);
}

const renderEmbedPolicyDenied = (error: Policy.PolicyDeniedError) => {
	const isExpired = error.reason === Video.LINK_EXPIRED_POLICY_REASON;
	return Effect.succeed(
		<div className="flex flex-col justify-center items-center px-6 min-h-screen text-center text-white bg-black">
			<h1 className="mb-3 text-2xl font-bold">
				{isExpired ? "This link has expired" : "This video is private"}
			</h1>
			<p className="max-w-sm text-gray-400">
				{isExpired ? (
					<>
						This shareable link is no longer active. If you own this Cap,{" "}
						<Link href="/login" className="underline text-white">
							sign in
						</Link>{" "}
						to view or update its sharing settings.
					</>
				) : (
					<>
						If you own this video, please <Link href="/login">sign in</Link> to
						manage sharing.
					</>
				)}
			</p>
		</div>,
	);
};

const renderNoSuchElement = () => Effect.sync(() => notFound());

export default async function EmbedVideoPage(
	props: PageProps<"/embed/[videoId]">,
) {
	const params = await props.params;
	const searchParams = await props.searchParams;
	const videoId = params.videoId as Video.VideoId;
	const minimal = searchParams.slack === "true";
	// `?t=` mirrors the share page, so an embed snippet copied "at 1:23" opens
	// there too. Repeated params arrive as an array; the parser takes the first.
	const embedOptions = parseEmbedOptions(searchParams);

	return Effect.gen(function* () {
		const videosPolicy = yield* VideosPolicy;

		const [video] = yield* Effect.promise(() =>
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
					linkExpiresAt: videos.linkExpiresAt,
					linkExpiryAction: videos.linkExpiryAction,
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
					hasPassword: sql`${videos.password} IS NOT NULL`.mapWith(Boolean),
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
				.where(and(eq(videos.id, videoId), isNull(organizations.tombstoneAt))),
		).pipe(Policy.withPublicPolicy(videosPolicy.canView(videoId)));

		if (!video) return Option.none();
		const viewerHasMemberAccess =
			video.linkExpiresAt instanceof Date && video.linkExpiryAction !== "delete"
				? yield* videosPolicy.hasExplicitMemberAccess({
						id: video.id,
						ownerId: video.ownerId,
					})
				: false;
		return Option.some({
			video: withoutCreatorClient(video),
			viewerHasMemberAccess,
		});
	}).pipe(
		Effect.flatten,
		Effect.map(
			({ video, viewerHasMemberAccess }) =>
				({ needsPassword: false, video, viewerHasMemberAccess }) as const,
		),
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
						viewerHasMemberAccess={data.viewerHasMemberAccess}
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
		provideOptionalAuth,
		EffectRuntime.runPromise,
	);
}

async function EmbedContent({
	video: { organizationMetadata, ...video },
	viewerHasMemberAccess,
	options,
	minimal,
}: {
	video: Omit<
		typeof videos.$inferSelect,
		"password" | "archivedAt" | "linkExpiredAt"
	> & {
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
	viewerHasMemberAccess: boolean;
	options: EmbedOptions;
	minimal: boolean;
}) {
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

	let aiGenerationEnabled = false;
	let ownerIsProUser = false;

	if (videoOwner) {
		aiGenerationEnabled = await isAiGenerationEnabled(videoOwner);
		ownerIsProUser = userIsPro(videoOwner);
	}

	if (
		video.isScreenshot !== true &&
		!rules.settings.disableTranscript &&
		video.transcriptionStatus !== "COMPLETE" &&
		video.transcriptionStatus !== "PROCESSING" &&
		video.transcriptionStatus !== "SKIPPED" &&
		video.transcriptionStatus !== "NO_AUDIO" &&
		video.transcriptionStatus !== "ERROR"
	) {
		transcribeVideo(video.id, video.ownerId, aiGenerationEnabled);
	}

	const currentMetadata = (video.metadata as VideoMetadata) || {};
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

	if (video.isScreenshot === true) {
		return (
			<div className="flex justify-center items-center min-h-screen text-white bg-black">
				<p>Screenshots cannot be embedded</p>
			</div>
		);
	}

	// Same quota gate as the share page, so embeds are not a loophole around
	// it. Fail-open: a broken count must never take the embed down.
	const overShareLimit =
		!ownerIsProUser &&
		(await isVideoOverShareableLinkLimit({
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
		}));

	const overDurationLimit =
		!overShareLimit &&
		!ownerIsProUser &&
		(await isVideoOverFreePlanDuration({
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
		}));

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

	const customThumbnailKey = getCustomThumbnailKey(video);
	const [commentsQuery, ownerImageUrl, branding, posterUrl] = await Promise.all(
		[
			db()
				.select({
					id: comments.id,
					content: comments.content,
					timestamp: comments.timestamp,
					type: comments.type,
					authorId: comments.authorId,
					videoId: comments.videoId,
					createdAt: comments.createdAt,
					updatedAt: comments.updatedAt,
					parentCommentId: comments.parentCommentId,
					mediaKey: comments.mediaKey,
					mediaDuration: comments.mediaDuration,
					mediaMeta: comments.mediaMeta,
					authorName: users.name,
				})
				.from(comments)
				.leftJoin(users, eq(comments.authorId, users.id))
				.where(eq(comments.videoId, video.id)),
			Effect.gen(function* () {
				const imageUploads = yield* ImageUploads;
				return yield* Option.fromNullable(videoOwner?.image).pipe(
					Option.map(imageUploads.resolveImageUrl),
					Effect.transposeOption,
					Effect.map(Option.getOrNull),
				);
			}).pipe(EffectRuntime.runPromise),
			Effect.gen(function* () {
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
			}).pipe(EffectRuntime.runPromise),
			customThumbnailKey
				? getCustomThumbnailUrl(
						{ ...video, owner: { id: video.ownerId } },
						customThumbnailKey,
						{
							viewerIsOwner: user?.id === video.ownerId,
							viewerHasMemberAccess,
						},
					)
				: Promise.resolve(null),
		],
	);

	const playerBrand = getPlayerBrand({
		ownerIsPro: ownerIsProUser,
		organizationMetadata,
	});

	const {
		orgSettings: _orgSettings,
		linkExpiresAt: _linkExpiresAt,
		linkExpiryAction: _linkExpiryAction,
		...embedData
	} = video;

	return (
		<EmbedVideo
			data={embedData}
			branding={ownerIsProUser && !options.showBranding ? null : branding}
			posterUrl={posterUrl}
			playerBrand={playerBrand}
			user={user}
			comments={commentsQuery}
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
			Video.getRetainedRecordingOutputKey(
				video.ownerId,
				video.id,
				video.source.outputKey,
			) ?? `${video.ownerId}/${video.id}/result.mp4`,
		);
	} catch (error) {
		console.error("[EmbedVideoPage] Free plan first view check failed:", error);
		return "play";
	}
}
