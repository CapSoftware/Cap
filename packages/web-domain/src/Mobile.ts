import {
	HttpApi,
	HttpApiEndpoint,
	HttpApiError,
	HttpApiGroup,
	HttpApiSchema,
	OpenApi,
} from "@effect/platform";
import { Schema } from "effect";
import { HttpAuthMiddleware } from "./Authentication.ts";
import { CommentId } from "./Comment.ts";
import { FolderColor, FolderId } from "./Folder.ts";
import { OrganisationId } from "./Organisation.ts";
import { SpaceIdOrOrganisationId } from "./Space.ts";
import { UploadTarget } from "./Storage.ts";
import { UserId } from "./User.ts";
import { UploadPhase, VideoId } from "./Video.ts";

const isExpoAuthPath = (pathname: string) => pathname === "/--/auth";
export const mobileFreeRecordingDurationSeconds = 5 * 60;
export const mobileRecordingDurationToleranceSeconds = 5;

export const isMobileRecordingDurationAllowed = ({
	durationSeconds,
	isPro,
}: {
	durationSeconds: number;
	isPro: boolean;
}) =>
	isPro ||
	durationSeconds <=
		mobileFreeRecordingDurationSeconds +
			mobileRecordingDurationToleranceSeconds;

// The total and the segment durations are both client-reported; gating on the larger stops a client that
// only understates the total. Authoritative enforcement needs the length measured after processing.
export const mobileRecordingGateDurationSeconds = ({
	durationSeconds,
	videoSegments,
}: {
	durationSeconds: number;
	videoSegments: ReadonlyArray<{ duration: number }>;
}) =>
	Math.max(
		durationSeconds,
		videoSegments.reduce((total, segment) => total + segment.duration, 0),
	);

export const isMobileAuthRedirectUri = (redirectUri: string) => {
	try {
		const redirectUrl = new URL(redirectUri);
		if (redirectUrl.protocol === "cap:") {
			return (
				redirectUrl.hostname === "auth" &&
				redirectUrl.username === "" &&
				redirectUrl.password === "" &&
				redirectUrl.port === "" &&
				redirectUrl.pathname === "" &&
				redirectUrl.search === "" &&
				redirectUrl.hash === ""
			);
		}

		if (
			redirectUrl.protocol !== "exp+cap:" ||
			redirectUrl.hostname !== "expo-development-client" ||
			redirectUrl.username !== "" ||
			redirectUrl.password !== "" ||
			redirectUrl.port !== "" ||
			redirectUrl.hash !== ""
		) {
			return false;
		}

		if (isExpoAuthPath(redirectUrl.pathname)) return redirectUrl.search === "";

		const embeddedUrl = redirectUrl.searchParams.get("url");
		if (
			!embeddedUrl ||
			Array.from(redirectUrl.searchParams.keys()).length !== 1
		)
			return false;

		const parsedEmbeddedUrl = new URL(embeddedUrl);
		return (
			isExpoAuthPath(parsedEmbeddedUrl.pathname) &&
			parsedEmbeddedUrl.search === "" &&
			parsedEmbeddedUrl.hash === ""
		);
	} catch {
		return false;
	}
};

export const createMobileSessionLoginRedirectUrl = ({
	deploymentOrigin,
	requestUrl,
	provider,
	organizationId,
}: {
	deploymentOrigin: string;
	requestUrl: string;
	provider?: "apple" | "google" | "workos";
	organizationId?: string;
}) => {
	const canonicalOrigin = new URL(deploymentOrigin).origin;
	const incomingUrl = new URL(requestUrl, canonicalOrigin);
	const continuationUrl = new URL(
		`${incomingUrl.pathname}${incomingUrl.search}`,
		canonicalOrigin,
	);
	if (provider === "workos") {
		continuationUrl.searchParams.delete("provider");
		continuationUrl.searchParams.delete("organizationId");
	}
	const loginRedirectUrl = new URL("/login", canonicalOrigin);
	loginRedirectUrl.searchParams.set("next", continuationUrl.toString());

	if (provider === "apple" || provider === "google") {
		loginRedirectUrl.searchParams.set("mobileProvider", provider);
	} else if (provider === "workos") {
		loginRedirectUrl.searchParams.set("mobileProvider", "workos");
		if (organizationId) {
			loginRedirectUrl.searchParams.set("organizationId", organizationId);
		}
	}

	return loginRedirectUrl;
};

const MobileAuthRedirectUri = Schema.String.pipe(
	Schema.filter(
		(redirectUri) =>
			isMobileAuthRedirectUri(redirectUri) ||
			"Invalid mobile auth redirect URI",
	),
);

export const MobileApiKeyResponse = Schema.Struct({
	type: Schema.Literal("api_key"),
	apiKey: Schema.String,
	userId: UserId,
});

export const MobileSuccessResponse = Schema.Struct({
	success: Schema.Literal(true),
});

export const MobileAuthConfigResponse = Schema.Struct({
	appleAuthAvailable: Schema.Boolean,
	googleAuthAvailable: Schema.Boolean,
	workosAuthAvailable: Schema.Boolean,
});

export const MobileSessionRequestParams = Schema.Struct({
	redirectUri: Schema.optional(MobileAuthRedirectUri),
	provider: Schema.optional(Schema.Literal("apple", "google", "workos")),
	organizationId: Schema.optional(Schema.String),
	state: Schema.optional(
		Schema.String.pipe(Schema.pattern(/^[A-Za-z0-9_-]{16,128}$/)),
	),
});

export const createMobileAuthCallbackUrl = (
	redirectUrl: URL,
	{ apiKey, userId, state }: { apiKey: string; userId: string; state?: string },
) => {
	const callbackUrl = new URL(redirectUrl);
	callbackUrl.searchParams.set("api_key", apiKey);
	callbackUrl.searchParams.set("user_id", userId);
	if (state !== undefined) callbackUrl.searchParams.set("state", state);
	return callbackUrl;
};

export const MobileEmailSessionRequestInput = Schema.Struct({
	email: Schema.String,
});

export const MobileEmailSessionVerifyInput = Schema.Struct({
	email: Schema.String,
	code: Schema.String,
});

export class MobileTooManyRequests extends HttpApiSchema.EmptyError<MobileTooManyRequests>()(
	{
		tag: "TooManyRequests",
		status: 429,
	},
) {}

export const MobileAccountDeletionInput = Schema.Struct({
	confirmation: Schema.Literal("DELETE"),
});

export const MobileUserBlockInput = Schema.Struct({
	userId: UserId,
});

export const MobileNotificationPreferences = Schema.Struct({
	comments: Schema.Boolean,
	replies: Schema.Boolean,
	views: Schema.Boolean,
	anonymousViews: Schema.Boolean,
	reactions: Schema.Boolean,
});

export const MobileNotificationPreferencesInput = Schema.Struct({
	comments: Schema.optional(Schema.Boolean),
	replies: Schema.optional(Schema.Boolean),
	views: Schema.optional(Schema.Boolean),
	anonymousViews: Schema.optional(Schema.Boolean),
	reactions: Schema.optional(Schema.Boolean),
});

export const MobilePushTokenInput = Schema.Struct({
	token: Schema.String.pipe(Schema.pattern(/^[0-9a-fA-F]{32,200}$/)),
	environment: Schema.Literal("sandbox", "production"),
});

export const MobilePushTokenRemoveInput = Schema.Struct({
	token: Schema.String.pipe(Schema.maxLength(200)),
});

export const mobileEventBatchLimit = 50;

const MobileAppVersion = Schema.String.pipe(
	Schema.pattern(/^\d{1,10}(\.\d{1,10}){0,3}$/),
);

export const MobileEventValue = Schema.Union(
	Schema.String.pipe(Schema.maxLength(120)),
	Schema.Number.pipe(Schema.finite()),
	Schema.Boolean,
);

export const MobileEvent = Schema.Struct({
	name: Schema.String.pipe(Schema.pattern(/^[a-z][a-z0-9_]{0,63}$/)),
	timestamp: Schema.Number.pipe(Schema.finite()),
	properties: Schema.optional(
		Schema.Record({
			key: Schema.String.pipe(Schema.maxLength(40)),
			value: MobileEventValue,
		}),
	),
});

export const MobileEventsInput = Schema.Struct({
	sentAt: Schema.Number.pipe(Schema.finite()),
	app: Schema.Struct({
		version: MobileAppVersion,
		build: Schema.String.pipe(Schema.pattern(/^\d{1,20}$/)),
		os: MobileAppVersion,
		device: Schema.Literal("phone", "tablet"),
	}),
	events: Schema.Array(MobileEvent).pipe(
		Schema.minItems(1),
		Schema.maxItems(mobileEventBatchLimit),
	),
});

export const MobileContentReportInput = Schema.Struct({
	reason: Schema.Literal(
		"harassment",
		"hate",
		"sexual",
		"violence",
		"copyright",
		"other",
	),
});

export const MobileAuthHeaders = Schema.Struct({
	authorization: Schema.optional(Schema.String),
});

export const MobileUser = Schema.Struct({
	id: UserId,
	name: Schema.NullOr(Schema.String),
	lastName: Schema.optional(Schema.NullOr(Schema.String)),
	email: Schema.String,
	imageUrl: Schema.NullOr(Schema.String),
	activeOrganizationId: OrganisationId,
});

export const MobileOrganization = Schema.Struct({
	id: OrganisationId,
	name: Schema.String,
	iconUrl: Schema.NullOr(Schema.String),
	role: Schema.Literal("owner", "admin", "member"),
});

export const MobileSpace = Schema.Struct({
	id: SpaceIdOrOrganisationId,
	name: Schema.String,
	iconUrl: Schema.NullOr(Schema.String),
	kind: Schema.Literal("organization", "space"),
	privacy: Schema.Literal("Public", "Private"),
	role: Schema.NullOr(Schema.Literal("owner", "admin", "member")),
	canManage: Schema.Boolean,
	hasPassword: Schema.Boolean,
});

export const MobileFolder = Schema.Struct({
	id: FolderId,
	name: Schema.String,
	color: FolderColor,
	parentId: Schema.NullOr(FolderId),
	videoCount: Schema.Number,
});

export const MobileUploadProgress = Schema.Struct({
	uploaded: Schema.Number,
	total: Schema.Number,
	phase: UploadPhase,
	processingProgress: Schema.Number,
	processingMessage: Schema.NullOr(Schema.String),
	processingError: Schema.NullOr(Schema.String),
});

export const MobileLinkAccess = Schema.Literal("anyone", "restricted");

export const MobileCapSummary = Schema.Struct({
	id: VideoId,
	shareUrl: Schema.String,
	title: Schema.String,
	createdAt: Schema.String,
	updatedAt: Schema.String,
	ownerId: Schema.optional(UserId),
	ownerName: Schema.String,
	durationSeconds: Schema.NullOr(Schema.Number),
	thumbnailUrl: Schema.NullOr(Schema.String),
	thumbnailCacheKey: Schema.optional(Schema.NullOr(Schema.String)),
	folderId: Schema.NullOr(FolderId),
	public: Schema.Boolean,
	protected: Schema.Boolean,
	viewCount: Schema.Number,
	commentCount: Schema.Number,
	reactionCount: Schema.Number,
	upload: Schema.NullOr(MobileUploadProgress),
	ownedByCurrentUser: Schema.optional(Schema.Boolean),
	linkAccess: Schema.optional(MobileLinkAccess),
	linkRestricted: Schema.optional(Schema.Boolean),
});

export const MobileComment = Schema.Struct({
	id: CommentId,
	videoId: VideoId,
	type: Schema.Literal("text", "emoji"),
	content: Schema.String,
	timestamp: Schema.NullOr(Schema.Number),
	parentCommentId: Schema.NullOr(CommentId),
	createdAt: Schema.String,
	updatedAt: Schema.String,
	author: Schema.Struct({
		id: UserId,
		name: Schema.NullOr(Schema.String),
		imageUrl: Schema.NullOr(Schema.String),
	}),
});

export const MobileChapter = Schema.Struct({
	title: Schema.String,
	start: Schema.Number,
});

export const MobileViewerSettings = Schema.Struct({
	disableSummary: Schema.Boolean,
	disableCaptions: Schema.Boolean,
	disableChapters: Schema.Boolean,
	disableReactions: Schema.Boolean,
	disableTranscript: Schema.Boolean,
	disableComments: Schema.Boolean,
});

export const MobileCapViewer = Schema.Struct({
	settings: MobileViewerSettings,
	defaultPlaybackSpeed: Schema.Number,
	canDownload: Schema.Boolean,
	isScreenshot: Schema.Boolean,
	overShareLimit: Schema.Boolean,
	ownerImageUrl: Schema.NullOr(Schema.String),
	aiGenerationStatus: Schema.NullOr(Schema.String),
});

export const MobileCapDetail = Schema.Struct({
	cap: MobileCapSummary,
	summary: Schema.NullOr(Schema.String),
	chapters: Schema.Array(MobileChapter),
	transcriptionStatus: Schema.NullOr(
		Schema.Literal("PROCESSING", "COMPLETE", "ERROR", "SKIPPED", "NO_AUDIO"),
	),
	comments: Schema.Array(MobileComment),
	shareUrl: Schema.String,
	viewer: Schema.optional(MobileCapViewer),
});

export const MobileCapAccessResponse = Schema.Struct({
	status: Schema.Literal("granted", "password_required", "restricted"),
});

export const MobileCapUnlockInput = Schema.Struct({
	password: Schema.String,
});

export const MobileCapUnlockResponse = Schema.Struct({
	accessToken: Schema.String,
	expiresAt: Schema.String,
});

export const MobileCapViewInput = Schema.Struct({
	sessionId: Schema.String,
});

export const MobileCapsListParams = Schema.Struct({
	folderId: Schema.optional(Schema.String),
	spaceId: Schema.optional(Schema.String),
	page: Schema.optional(Schema.String),
	limit: Schema.optional(Schema.String),
});

export const MobileCapsListResponse = Schema.Struct({
	folders: Schema.Array(MobileFolder),
	caps: Schema.Array(MobileCapSummary),
	page: Schema.Number,
	limit: Schema.Number,
	total: Schema.Number,
	collectionTotal: Schema.optional(Schema.Number),
	hasMore: Schema.Boolean,
});

export const MobileCapStatus = Schema.Struct({
	id: VideoId,
	upload: Schema.NullOr(MobileUploadProgress),
});

export const MobileCapStatusesInput = Schema.Struct({
	ids: Schema.Array(VideoId),
});

export const MobileCapStatusesResponse = Schema.Struct({
	caps: Schema.Array(MobileCapStatus),
});

export const MobileBootstrapResponse = Schema.Struct({
	user: MobileUser,
	organizations: Schema.Array(MobileOrganization),
	activeOrganizationId: Schema.NullOr(OrganisationId),
	rootFolders: Schema.Array(MobileFolder),
	spaces: Schema.optional(Schema.Array(MobileSpace)),
});

export const MobileActiveOrganizationInput = Schema.Struct({
	organizationId: OrganisationId,
});

export const MobileProfileInput = Schema.Struct({
	name: Schema.String,
	lastName: Schema.NullOr(Schema.String),
});

export const MobileProfileImageInput = Schema.Struct({
	data: Schema.String,
	contentType: Schema.String,
	fileName: Schema.String,
});

export const MobileCapSharingInput = Schema.Struct({
	public: Schema.Boolean,
	linkAccess: Schema.optional(MobileLinkAccess),
});

export const MobileCapSharingAudience = Schema.Struct({
	hasOrganizationRestriction: Schema.Boolean,
	canOpenToAnyone: Schema.Boolean,
});

export const MobileCapTitleInput = Schema.Struct({
	title: Schema.String,
});

export const MobileCapPasswordInput = Schema.Struct({
	password: Schema.NullOr(Schema.String),
});

export const MobileCapEditState = Schema.Struct({
	status: Schema.Literal("available", "pro_required", "not_editable", "busy"),
	duration: Schema.Number,
	hasEdits: Schema.Boolean,
});

export const MobileCapEditInput = Schema.Struct({
	sourceDuration: Schema.Number,
	keepRanges: Schema.Array(
		Schema.Struct({ start: Schema.Number, end: Schema.Number }),
	).pipe(Schema.minItems(1), Schema.maxItems(500)),
});

export const MobileFolderCreateInput = Schema.Struct({
	name: Schema.String,
	color: Schema.optional(FolderColor),
	spaceId: Schema.optional(SpaceIdOrOrganisationId),
});

export const MobileVideoPath = Schema.Struct({
	id: VideoId,
});

export const MobileCommentPath = Schema.Struct({
	id: CommentId,
});

export const MobileUploadPath = Schema.Struct({
	id: VideoId,
});

export const MobileCommentCreateInput = Schema.Struct({
	content: Schema.String,
	timestamp: Schema.NullOr(Schema.Number),
	parentCommentId: Schema.optional(Schema.NullOr(CommentId)),
});

export const MobileReactionCreateInput = Schema.Struct({
	content: Schema.String,
	timestamp: Schema.NullOr(Schema.Number),
});

export const MobilePlaybackResponse = Schema.Struct({
	kind: Schema.Literal("mp4", "hls"),
	url: Schema.String,
	transcriptUrl: Schema.NullOr(Schema.String),
});

export const MobileDownloadResponse = Schema.Struct({
	fileName: Schema.String,
	url: Schema.String,
});

export const MobileAnalyticsRange = Schema.Literal(
	"24h",
	"7d",
	"30d",
	"lifetime",
);

export const MobileAnalyticsParams = Schema.Struct({
	range: Schema.optional(MobileAnalyticsRange),
});

export const MobileOrganizationAnalyticsParams = Schema.Struct({
	range: Schema.optional(MobileAnalyticsRange),
	spaceId: Schema.optional(Schema.String),
});

export const MobileAnalyticsBreakdown = Schema.Struct({
	name: Schema.String,
	subtitle: Schema.optional(Schema.NullOr(Schema.String)),
	views: Schema.Number,
	percentage: Schema.Number,
});

export const MobileAnalyticsData = Schema.Struct({
	capName: Schema.String,
	counts: Schema.Struct({
		caps: Schema.Number,
		views: Schema.Number,
		comments: Schema.Number,
		reactions: Schema.Number,
	}),
	chart: Schema.Array(
		Schema.Struct({
			bucket: Schema.String,
			caps: Schema.Number,
			views: Schema.Number,
			comments: Schema.Number,
			reactions: Schema.Number,
		}),
	),
	breakdowns: Schema.Struct({
		countries: Schema.Array(MobileAnalyticsBreakdown),
		cities: Schema.Array(MobileAnalyticsBreakdown),
		browsers: Schema.Array(MobileAnalyticsBreakdown),
		operatingSystems: Schema.Array(MobileAnalyticsBreakdown),
		devices: Schema.Array(MobileAnalyticsBreakdown),
		topCaps: Schema.Array(
			MobileAnalyticsBreakdown.pipe(
				Schema.extend(Schema.Struct({ id: VideoId })),
			),
		),
	}),
});

export const MobileAnalyticsResponse = Schema.Struct({
	available: Schema.Boolean,
	data: Schema.NullOr(MobileAnalyticsData),
});

export const MobileOrganizationSettings = Schema.Struct({
	id: OrganisationId,
	name: Schema.String,
	role: Schema.Literal("owner", "admin", "member"),
	canManage: Schema.Boolean,
	iconUrl: Schema.NullOr(Schema.String),
	allowedEmailDomain: Schema.NullOr(Schema.String),
	allowPublicLinkOverride: Schema.Boolean,
	customDomain: Schema.NullOr(Schema.String),
	domainVerified: Schema.Boolean,
});

export const MobileOrganizationSettingsInput = Schema.Struct({
	name: Schema.String,
	allowedEmailDomain: Schema.NullOr(Schema.String),
});

export const MobileOrganizationIconInput = Schema.Struct({
	data: Schema.String,
	contentType: Schema.String,
	fileName: Schema.String,
});

export const MobileLoomImportInput = Schema.Struct({
	loomUrl: Schema.String,
});

export const MobileLoomImportResponse = Schema.Struct({
	id: VideoId,
	shareUrl: Schema.String,
});

export const MobileUploadCreateInput = Schema.Struct({
	organizationId: Schema.optional(OrganisationId),
	folderId: Schema.optional(FolderId),
	fileName: Schema.String,
	contentType: Schema.String,
	contentLength: Schema.optional(Schema.Number),
	durationSeconds: Schema.optional(Schema.Number),
	width: Schema.optional(Schema.Number),
	height: Schema.optional(Schema.Number),
	fps: Schema.optional(Schema.Number),
});

export const MobileUploadCreateResponse = Schema.Struct({
	id: VideoId,
	shareUrl: Schema.String,
	rawFileKey: Schema.String,
	upload: UploadTarget,
});

export const MobileUploadProgressInput = Schema.Struct({
	uploaded: Schema.Number,
	total: Schema.Number,
});

export const MobileUploadCompleteInput = Schema.Struct({
	rawFileKey: Schema.String,
	contentLength: Schema.optional(Schema.Number),
});

export const MobileRecordingCreateInput = Schema.Struct({
	organizationId: Schema.optional(OrganisationId),
	folderId: Schema.optional(FolderId),
	fileName: Schema.String,
	width: Schema.Number,
	height: Schema.Number,
	fps: Schema.Number,
});

export const MobileRecordingCreateResponse = Schema.Struct({
	id: VideoId,
	shareUrl: Schema.String,
});

export const MobileRecordingUploadTargetsInput = Schema.Struct({
	subpaths: Schema.Array(Schema.String),
});

export const MobileRecordingUploadTargetsResponse = Schema.Struct({
	uploads: Schema.Record({ key: Schema.String, value: UploadTarget }),
});

export const MobileRecordingSegment = Schema.Struct({
	index: Schema.Number,
	duration: Schema.Number,
});

export const MobileRecordingCompleteInput = Schema.Struct({
	durationSeconds: Schema.Number,
	totalBytes: Schema.Number,
	videoSegments: Schema.Array(MobileRecordingSegment),
	audioSegments: Schema.Array(MobileRecordingSegment),
});

export class MobileHttpApi extends HttpApiGroup.make("mobile")
	.add(
		HttpApiEndpoint.get("getAuthConfig", "/session/config").addSuccess(
			MobileAuthConfigResponse,
		),
	)
	.add(
		HttpApiEndpoint.get("requestSession", "/session/request")
			.setUrlParams(MobileSessionRequestParams)
			.addSuccess(MobileApiKeyResponse)
			.addError(HttpApiError.InternalServerError)
			.addError(HttpApiError.BadRequest)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.post("requestEmailSession", "/session/email/request")
			.setPayload(MobileEmailSessionRequestInput)
			.addSuccess(MobileSuccessResponse)
			.addError(HttpApiError.InternalServerError)
			.addError(HttpApiError.BadRequest)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound)
			.addError(MobileTooManyRequests),
	)
	.add(
		HttpApiEndpoint.post("verifyEmailSession", "/session/email/verify")
			.setPayload(MobileEmailSessionVerifyInput)
			.addSuccess(MobileApiKeyResponse)
			.addError(HttpApiError.InternalServerError)
			.addError(HttpApiError.BadRequest)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound)
			.addError(MobileTooManyRequests),
	)
	.add(
		HttpApiEndpoint.post("revokeSession", "/session/revoke")
			.setHeaders(MobileAuthHeaders)
			.addSuccess(MobileSuccessResponse)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.post("requestAccountDeletion", "/user/account-deletion")
			.setPayload(MobileAccountDeletionInput)
			.addSuccess(MobileSuccessResponse)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.BadRequest)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.InternalServerError)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.post("blockUser", "/user/blocks")
			.setPayload(MobileUserBlockInput)
			.addSuccess(MobileSuccessResponse)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.BadRequest)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.get(
			"getNotificationPreferences",
			"/user/notification-preferences",
		)
			.addSuccess(MobileNotificationPreferences)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.patch(
			"updateNotificationPreferences",
			"/user/notification-preferences",
		)
			.setPayload(MobileNotificationPreferencesInput)
			.addSuccess(MobileNotificationPreferences)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.BadRequest)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.post("registerPushToken", "/user/push-tokens")
			.setHeaders(MobileAuthHeaders)
			.setPayload(MobilePushTokenInput)
			.addSuccess(MobileSuccessResponse)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.BadRequest)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.post("removePushToken", "/user/push-tokens/remove")
			.setPayload(MobilePushTokenRemoveInput)
			.addSuccess(MobileSuccessResponse)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.BadRequest)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.post("trackEvents", "/events")
			.setPayload(MobileEventsInput)
			.addSuccess(MobileSuccessResponse)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.InternalServerError)
			.addError(HttpApiError.BadRequest)
			.addError(MobileTooManyRequests),
	)
	.add(
		HttpApiEndpoint.get("bootstrap", "/bootstrap")
			.addSuccess(MobileBootstrapResponse)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.patch("setActiveOrganization", "/user/active-organization")
			.setPayload(MobileActiveOrganizationInput)
			.addSuccess(MobileBootstrapResponse)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.patch("updateProfile", "/user/profile")
			.setPayload(MobileProfileInput)
			.addSuccess(MobileUser)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.BadRequest)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.put("updateProfileImage", "/user/profile/image")
			.setPayload(MobileProfileImageInput)
			.addSuccess(MobileUser)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.BadRequest)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.del("removeProfileImage", "/user/profile/image")
			.addSuccess(MobileUser)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.get("listCaps", "/caps")
			.setUrlParams(MobileCapsListParams)
			.addSuccess(MobileCapsListResponse)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.post("getCapStatuses", "/caps/statuses")
			.setPayload(MobileCapStatusesInput)
			.addSuccess(MobileCapStatusesResponse)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.BadRequest)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.post("createFolder", "/folders")
			.setPayload(MobileFolderCreateInput)
			.addSuccess(MobileFolder)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.BadRequest)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.get("getCap", "/caps/:id")
			.setPath(MobileVideoPath)
			.addSuccess(MobileCapDetail)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.get("getCapAccess", "/caps/:id/access")
			.setPath(MobileVideoPath)
			.addSuccess(MobileCapAccessResponse)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.post("unlockCap", "/caps/:id/unlock")
			.setPath(MobileVideoPath)
			.setPayload(MobileCapUnlockInput)
			.addSuccess(MobileCapUnlockResponse)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.BadRequest)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.post("trackCapView", "/caps/:id/views")
			.setPath(MobileVideoPath)
			.setPayload(MobileCapViewInput)
			.addSuccess(MobileSuccessResponse)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.BadRequest)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.post("reportCap", "/caps/:id/report")
			.setPath(MobileVideoPath)
			.setPayload(MobileContentReportInput)
			.addSuccess(MobileSuccessResponse)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.BadRequest)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.InternalServerError)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.get("getCapThumbnail", "/caps/:id/thumbnail")
			.setPath(MobileVideoPath)
			.addSuccess(Schema.String)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.get("getCapSharingAudience", "/caps/:id/sharing/audience")
			.setPath(MobileVideoPath)
			.addSuccess(MobileCapSharingAudience)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.patch("updateCapSharing", "/caps/:id/sharing")
			.setPath(MobileVideoPath)
			.setPayload(MobileCapSharingInput)
			.addSuccess(MobileCapSummary)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.Conflict)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.patch("updateCapTitle", "/caps/:id/title")
			.setPath(MobileVideoPath)
			.setPayload(MobileCapTitleInput)
			.addSuccess(MobileCapSummary)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.BadRequest)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.patch("updateCapPassword", "/caps/:id/password")
			.setPath(MobileVideoPath)
			.setPayload(MobileCapPasswordInput)
			.addSuccess(MobileCapSummary)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.BadRequest)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.del("deleteCap", "/caps/:id")
			.setPath(MobileVideoPath)
			.addSuccess(MobileSuccessResponse)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.get("getCapEdit", "/caps/:id/edit")
			.setPath(MobileVideoPath)
			.addSuccess(MobileCapEditState)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.post("saveCapEdit", "/caps/:id/edit")
			.setPath(MobileVideoPath)
			.setPayload(MobileCapEditInput)
			.addSuccess(MobileSuccessResponse)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.BadRequest)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound)
			.addError(HttpApiError.Conflict)
			.addError(HttpApiError.InternalServerError)
			.addError(MobileTooManyRequests),
	)
	.add(
		HttpApiEndpoint.post("restoreCapEdit", "/caps/:id/edit/restore")
			.setPath(MobileVideoPath)
			.addSuccess(MobileSuccessResponse)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.BadRequest)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound)
			.addError(HttpApiError.Conflict)
			.addError(HttpApiError.InternalServerError)
			.addError(MobileTooManyRequests),
	)
	.add(
		HttpApiEndpoint.get("getPlayback", "/caps/:id/playback")
			.setPath(MobileVideoPath)
			.addSuccess(MobilePlaybackResponse)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.get("getDownload", "/caps/:id/download")
			.setPath(MobileVideoPath)
			.addSuccess(MobileDownloadResponse)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.get("getCapAnalytics", "/caps/:id/analytics")
			.setPath(MobileVideoPath)
			.setUrlParams(MobileAnalyticsParams)
			.addSuccess(MobileAnalyticsResponse)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound)
			.addError(HttpApiError.InternalServerError),
	)
	.add(
		HttpApiEndpoint.get("getOrganizationAnalytics", "/analytics")
			.setUrlParams(MobileOrganizationAnalyticsParams)
			.addSuccess(MobileAnalyticsResponse)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound)
			.addError(HttpApiError.InternalServerError),
	)
	.add(
		HttpApiEndpoint.get("getOrganizationSettings", "/organization/settings")
			.addSuccess(MobileOrganizationSettings)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.patch(
			"updateOrganizationSettings",
			"/organization/settings",
		)
			.setPayload(MobileOrganizationSettingsInput)
			.addSuccess(MobileOrganizationSettings)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.BadRequest)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.put("updateOrganizationIcon", "/organization/settings/icon")
			.setPayload(MobileOrganizationIconInput)
			.addSuccess(MobileOrganizationSettings)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.BadRequest)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.del("removeOrganizationIcon", "/organization/settings/icon")
			.addSuccess(MobileOrganizationSettings)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.post("importLoom", "/imports/loom")
			.setPayload(MobileLoomImportInput)
			.addSuccess(MobileLoomImportResponse)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.BadRequest)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound)
			.addError(HttpApiError.InternalServerError),
	)
	.add(
		HttpApiEndpoint.post("createComment", "/caps/:id/comments")
			.setPath(MobileVideoPath)
			.setPayload(MobileCommentCreateInput)
			.addSuccess(MobileComment)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.del("deleteComment", "/comments/:id")
			.setPath(MobileCommentPath)
			.addSuccess(MobileSuccessResponse)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.post("createReaction", "/caps/:id/reactions")
			.setPath(MobileVideoPath)
			.setPayload(MobileReactionCreateInput)
			.addSuccess(MobileComment)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.post("createUpload", "/uploads")
			.setPayload(MobileUploadCreateInput)
			.addSuccess(MobileUploadCreateResponse)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.post("updateUploadProgress", "/uploads/:id/progress")
			.setPath(MobileUploadPath)
			.setPayload(MobileUploadProgressInput)
			.addSuccess(MobileSuccessResponse)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.post("completeUpload", "/uploads/:id/complete")
			.setPath(MobileUploadPath)
			.setPayload(MobileUploadCompleteInput)
			.addSuccess(MobileSuccessResponse)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.post("createRecording", "/recordings")
			.setPayload(MobileRecordingCreateInput)
			.addSuccess(MobileRecordingCreateResponse)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.BadRequest)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.post(
			"createRecordingUploadTargets",
			"/recordings/:id/segments/targets",
		)
			.setPath(MobileUploadPath)
			.setPayload(MobileRecordingUploadTargetsInput)
			.addSuccess(MobileRecordingUploadTargetsResponse)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.BadRequest)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	)
	.add(
		HttpApiEndpoint.post("completeRecording", "/recordings/:id/complete")
			.setPath(MobileUploadPath)
			.setPayload(MobileRecordingCompleteInput)
			.addSuccess(MobileSuccessResponse)
			.middleware(HttpAuthMiddleware)
			.addError(HttpApiError.BadRequest)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.NotFound),
	) {}

export class MobileApiContract extends HttpApi.make("cap-mobile-api")
	.add(MobileHttpApi)
	.annotateContext(
		OpenApi.annotations({
			title: "Cap Mobile API",
			description: "Authenticated API used by the Cap iOS app",
		}),
	)
	.prefix("/api/mobile") {}
