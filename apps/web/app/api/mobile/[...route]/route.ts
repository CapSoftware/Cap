import crypto from "node:crypto";
import { authApiKeyRowFor, newAuthApiKey } from "@cap/database/auth/api-keys";
import { authOptions } from "@cap/database/auth/auth-options";
import { isDisposableEmailSignup } from "@cap/database/auth/disposable-signup";
import {
	isEmailAllowedForSignup,
	isEmailBlockedFromSignup,
	isEmailShape,
	normalizeSignInEmail,
} from "@cap/database/auth/domain-utils";
import { revokeAllCredentials } from "@cap/database/auth/revoke-credentials";
import {
	decrypt,
	encrypt,
	hashPassword,
	verifyPassword as verifyPlainPassword,
} from "@cap/database/crypto";
import { getEmailDeliveryStatus, sendEmail } from "@cap/database/emails/config";
import { OTPEmail } from "@cap/database/emails/otp-email";
import { nanoId } from "@cap/database/helpers";
import { resolveOrCreateActiveOrganization } from "@cap/database/organization-pointer";
import * as Db from "@cap/database/schema";
import { type ServerSecret, serverSecrets } from "@cap/database/server-secrets";
import { getNewVideoPublic } from "@cap/database/video-sharing-default";
import { buildEnv, serverEnv } from "@cap/env";
import { userIsPro } from "@cap/utils";
import {
	collectPasswordHashes,
	Database,
	findScreenshotObjectKey,
	getCurrentUser,
	ImageUploads,
	resolveEffectiveVideoRules,
	Storage,
	Tinybird,
	Videos,
	VideosPolicy,
	VideosRepo,
} from "@cap/web-backend";
import { getCustomThumbnailKey } from "@cap/web-backend/src/Storage/custom-thumbnail";
import { getPublishedRecordingThumbnailKey } from "@cap/web-backend/src/Storage/recording-output";
import {
	Comment,
	CurrentUser,
	Folder,
	Mobile,
	type Organisation,
	Space,
	User,
	Video,
} from "@cap/web-domain";
import {
	HttpApiBuilder,
	HttpApiError,
	HttpServerResponse,
} from "@effect/platform";
import type * as HttpServerRequest from "@effect/platform/HttpServerRequest";
import {
	and,
	count,
	desc,
	eq,
	exists,
	inArray,
	isNotNull,
	isNull,
	ne,
	or,
	sql,
} from "drizzle-orm";
import { Effect, Layer, Option } from "effect";
import { revalidatePath } from "next/cache";
import { getOrgAnalyticsData } from "@/app/(org)/dashboard/analytics/data";
import {
	createAccountDeletionRequest,
	createMobileContentReport,
	hasPendingAccountDeletion,
} from "@/lib/account-deletion-request";
import { isCommentRateLimited } from "@/lib/comment-rate-limit";
import { queueDesktopSegmentsFinalization } from "@/lib/desktop-segments-finalization";
import {
	isEmailCodeSendLimited,
	isEmailCodeVerifyLimited,
} from "@/lib/email-code-rate-limit";
import { isVideoOverFreePlanDuration } from "@/lib/free-plan-measure";
import { firstViewDecision } from "@/lib/free-plan-measure-probe";
import { logNewAccountAddress } from "@/lib/ip-reputation";
import {
	describeLinkAccessChoice,
	isLinkRestricted,
	linkAccessSettingsPatch,
	resolveLinkAccessWrite,
} from "@/lib/link-access";
import { importLoomVideoForOwner } from "@/lib/loom-csv-import";
import { toStoredUploadContentType } from "@/lib/media-processing-policy";
import { mobileUserAgent, prepareMobileEvents } from "@/lib/mobile-events";
import { pushSessionHash } from "@/lib/mobile-push";
import {
	resolveMobileRequestOrigin,
	resolveMobileWebResourceUrl,
} from "@/lib/mobile-request-origin";
import { createNotification, sendFirstViewEmail } from "@/lib/Notification";
import { resolveDefaultPlaybackSpeed } from "@/lib/playback-speed";
import { clientAddress, isRateLimited, RATE_LIMIT_IDS } from "@/lib/rate-limit";
import { apiToHandler } from "@/lib/server";
import { acceptsClientEvents, sendClientEvents } from "@/lib/server-analytics";
import { isVideoOverShareableLinkLimit } from "@/lib/shareable-link-quota";
import {
	capValidityToLinkExpiry,
	DEFAULT_SIGNED_URL_EXPIRES_SECONDS,
	playbackUrlValidity,
	unwrapOptionalValue,
} from "@/lib/signed-url-validity";
import { canViewSpaceAnalytics } from "@/lib/space-analytics-access";
import { enqueueVideoStorageNameSync } from "@/lib/sync-video-storage-names";
import { shouldRefuseTorExit, type TorExitSurface } from "@/lib/tor-exit-gate";
import { userPreferencesObject } from "@/lib/user-preferences-sql";
import { canUserDownloadVideo } from "@/lib/video-download-permissions";
import {
	restoreVideoToOriginalAsUser,
	saveVideoEditsAsUser,
	VideoEditError,
} from "@/lib/video-edit-save";
import {
	areEditSpecsEquivalent,
	createIdentityEditSpec,
} from "@/lib/video-edits";
import { startVideoProcessingWorkflow } from "@/lib/video-processing";

export const dynamic = "force-dynamic";

type CapRow = {
	id: Video.VideoId;
	ownerId: User.UserId;
	ownerPreferences: unknown;
	name: string;
	createdAt: Date;
	updatedAt: Date;
	ownerName: string | null;
	duration: number | null;
	folderId: Folder.FolderId | null;
	public: boolean;
	hasPassword: boolean;
	hasInheritedPassword: boolean;
	commentCount: number;
	reactionCount: number;
	uploadVideoId: Video.VideoId | null;
	uploadUploaded: number | null;
	uploadTotal: number | null;
	uploadPhase: Video.UploadPhase | null;
	processingProgress: number | null;
	processingMessage: string | null;
	processingError: string | null;
	metadata: unknown;
	transcriptionStatus:
		| "PROCESSING"
		| "COMPLETE"
		| "ERROR"
		| "SKIPPED"
		| "NO_AUDIO"
		| null;
};

type MobileCapSummary = (typeof Mobile.MobileCapSummary)["Type"];
type MobileVideoAccessStatus =
	(typeof Mobile.MobileCapAccessResponse)["Type"]["status"];
type MobileFolder = (typeof Mobile.MobileFolder)["Type"];
type MobileOrganization = (typeof Mobile.MobileOrganization)["Type"];
type MobileSpace = (typeof Mobile.MobileSpace)["Type"];
type MobileFolderCreateInput = (typeof Mobile.MobileFolderCreateInput)["Type"];
type MobileUploadCreateInput = (typeof Mobile.MobileUploadCreateInput)["Type"];
type MobileRecordingCreateInput =
	(typeof Mobile.MobileRecordingCreateInput)["Type"];
type MobileRecordingCompleteInput =
	(typeof Mobile.MobileRecordingCompleteInput)["Type"];
type MobileOrganizationSettings =
	(typeof Mobile.MobileOrganizationSettings)["Type"];
type MobileOrganizationSettingsInput =
	(typeof Mobile.MobileOrganizationSettingsInput)["Type"];
type MobileOrganizationIconInput =
	(typeof Mobile.MobileOrganizationIconInput)["Type"];
type MobileProfileInput = (typeof Mobile.MobileProfileInput)["Type"];
type MobileProfileImageInput = (typeof Mobile.MobileProfileImageInput)["Type"];
type MobilePushTokenInput = (typeof Mobile.MobilePushTokenInput)["Type"];
type MobileEventsInput = (typeof Mobile.MobileEventsInput)["Type"];
type MobileNotificationPreferences =
	(typeof Mobile.MobileNotificationPreferences)["Type"];
type MobileNotificationPreferencesInput =
	(typeof Mobile.MobileNotificationPreferencesInput)["Type"];

const emailCodePattern = /^\d{6}$/;
const emailCodeTtlMs = 10 * 60 * 1000;
const mobileImageMaxBytes = 1024 * 1024;
const mobileImageTypes = new Set(["image/jpeg", "image/png"]);
const domainPattern =
	/^(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z]{2,63}$/;

const toIsoString = (value: Date) => value.toISOString();

const getMobileEmailVerificationIdentifier = (email: string) =>
	`mobile:${crypto.createHash("sha256").update(email).digest("hex")}`;

const getAffectedRows = (result: unknown) => {
	if (Array.isArray(result)) {
		return (
			(result[0] as { affectedRows?: number } | undefined)?.affectedRows ?? 0
		);
	}

	return (result as { affectedRows?: number } | undefined)?.affectedRows ?? 0;
};

const hashEmailCode = (
	code: string,
	secret: ServerSecret = serverSecrets("mobile-email-code").sign,
) =>
	typeof secret === "string"
		? crypto.createHash("sha256").update(`${code}${secret}`).digest("hex")
		: crypto.createHmac("sha256", secret).update(code).digest("hex");

const emailCodeHashes = (code: string) =>
	serverSecrets("mobile-email-code").verify.map((secret) =>
		hashEmailCode(code, secret),
	);

const sendMobileEmailCode = async (email: string, code: string) => {
	const emailStatus = getEmailDeliveryStatus();
	if (!emailStatus.configured) {
		if (
			process.env.NODE_ENV === "production" &&
			buildEnv.NEXT_PUBLIC_IS_CAP === "true"
		) {
			throw new Error(emailStatus.reason);
		}
		console.log("");
		console.log("Cap mobile verification code (email delivery disabled)");
		console.log(emailStatus.reason);
		console.log(`Email: ${email}`);
		console.log(`Code: ${code}`);
		console.log("Expires in: 10 minutes");
		console.log("");
		return;
	}

	const delivery = await sendEmail({
		email,
		subject: "Your Cap Verification Code",
		react: OTPEmail({ code, email }),
	});
	if (delivery?.error) {
		throw new Error(
			`Failed to send verification email: ${delivery.error.message}`,
		);
	}
};

const getMobileRedirectUrl = (redirectUri: string) => {
	try {
		const redirectUrl = new URL(redirectUri);
		if (!Mobile.isMobileAuthRedirectUri(redirectUri)) return null;
		return redirectUrl;
	} catch {
		return null;
	}
};

const getEmailAuthAdapter = (headers: Headers) => {
	const adapter = authOptions(undefined, {
		onUserCreated: () => {
			logNewAccountAddress("mobile-email-session", headers);
		},
	}).adapter;
	const { createUser, getUserByEmail, updateUser } = adapter ?? {};

	if (!createUser || !getUserByEmail || !updateUser) {
		throw new Error("Email auth adapter is not configured");
	}

	return { createUser, getUserByEmail, updateUser };
};

const createOrUpdateEmailUser = async (email: string, headers: Headers) => {
	const { createUser, getUserByEmail, updateUser } =
		getEmailAuthAdapter(headers);
	const existingUser = await getUserByEmail(email);

	if (existingUser) {
		return updateUser({
			id: existingUser.id,
			emailVerified: new Date(),
		});
	}

	return createUser({
		email,
		emailVerified: new Date(),
		image: null,
		name: null,
	});
};

const parseBearerToken = (authorization: string | undefined) => {
	if (!authorization) return null;
	const [scheme, token] = authorization.split(" ");
	if (scheme?.toLowerCase() !== "bearer" || !token) return null;
	return token;
};

const parsePositiveInteger = (
	value: string | undefined,
	fallback: number,
	max: number,
) => {
	const parsed = Number(value);
	if (!Number.isFinite(parsed) || parsed < 1) return fallback;
	return Math.min(Math.trunc(parsed), max);
};

const getMetadataRecord = (metadata: unknown): Record<string, unknown> => {
	if (!metadata || typeof metadata !== "object" || Array.isArray(metadata)) {
		return {};
	}
	return metadata as Record<string, unknown>;
};

const getMetadataString = (metadata: Record<string, unknown>, key: string) => {
	const value = metadata[key];
	return typeof value === "string" && value.length > 0 ? value : null;
};

const getMetadataChapters = (metadata: Record<string, unknown>) => {
	const chapters = metadata.chapters;
	if (!Array.isArray(chapters)) return [];

	return chapters.flatMap((chapter) => {
		if (!chapter || typeof chapter !== "object" || Array.isArray(chapter)) {
			return [];
		}
		const value = chapter as Record<string, unknown>;
		const title = value.title;
		const start = value.start;
		if (typeof title !== "string" || typeof start !== "number") return [];
		return [{ title, start }];
	});
};

const getDeploymentOrigin = () => {
	const webUrl = serverEnv().WEB_URL;
	const vercelEnv = serverEnv().VERCEL_ENV;

	if (!vercelEnv || vercelEnv === "production") return webUrl;

	if (vercelEnv === "preview") {
		const branchHost = serverEnv().VERCEL_BRANCH_URL_HOST;
		if (branchHost?.endsWith(".vercel.app")) return `https://${branchHost}`;
	}

	return webUrl;
};

const getMobilePublicOrigin = (
	request: HttpServerRequest.HttpServerRequest,
) => {
	const requestHost =
		request.headers["x-forwarded-host"] ?? request.headers.host;
	let requestUrl = request.originalUrl;
	if (requestHost) {
		try {
			const url = new URL(requestUrl);
			url.host = requestHost.split(",")[0]?.trim() ?? url.host;
			requestUrl = url.toString();
		} catch {
			requestUrl = request.originalUrl;
		}
	}

	return resolveMobileRequestOrigin(
		getDeploymentOrigin(),
		requestUrl,
		requestHost,
	);
};

const getFileExtension = (input: MobileUploadCreateInput) => {
	const fileNameExtension = input.fileName.split(".").at(-1)?.toLowerCase();
	if (
		fileNameExtension &&
		fileNameExtension !== input.fileName.toLowerCase() &&
		/^[a-z0-9]+$/.test(fileNameExtension)
	) {
		return fileNameExtension;
	}

	if (input.contentType.includes("quicktime")) return "mov";
	if (input.contentType.includes("webm")) return "webm";
	if (input.contentType.includes("matroska")) return "mkv";
	if (input.contentType.includes("x-msvideo")) return "avi";
	if (input.contentType.includes("x-m4v")) return "m4v";
	return "mp4";
};

const MOBILE_SCREENSHOT_MAX_BYTES = 25 * 1024 * 1024;
const getScreenshotExtension = (contentType: string) => {
	const normalized = contentType.toLowerCase();
	if (normalized === "image/jpeg") return "jpg";
	if (normalized === "image/png") return "png";
	return null;
};

const getUploadTitle = (fileName: string) => {
	const title = fileName.replace(/\.[^/.]+$/, "").trim();
	return title.length > 0 ? title : "Mobile Upload";
};

// Web image imports leave a progress row behind, and the web never treats a
// screenshot as uploading, so the app shouldn't either.
const activeUploadJoin = and(
	eq(Db.videos.id, Db.videoUploads.videoId),
	eq(Db.videos.isScreenshot, false),
);

const toMobileCapSummary = (
	row: CapRow,
	viewCount: number,
	publicOrigin: string,
	currentUserId: User.UserId,
	// Set only after access was checked for this viewer, including any unlocked password.
	passwordVerified = false,
): MobileCapSummary => {
	const hasThumbnail =
		(!row.uploadVideoId || row.uploadPhase === "complete") &&
		(row.ownerId === currentUserId ||
			passwordVerified ||
			(!row.hasPassword && !row.hasInheritedPassword));
	const thumbnailVersion = row.updatedAt.getTime();
	return {
		id: row.id,
		ownerId: row.ownerId,
		shareUrl: `${publicOrigin}/s/${row.id}`,
		title: row.name,
		createdAt: toIsoString(row.createdAt),
		updatedAt: toIsoString(row.updatedAt),
		ownerName: row.ownerName ?? "",
		durationSeconds: row.duration,
		thumbnailUrl: hasThumbnail
			? `${publicOrigin}/api/mobile/caps/${encodeURIComponent(row.id)}/thumbnail?v=${thumbnailVersion}`
			: null,
		thumbnailCacheKey: hasThumbnail
			? `cap-thumbnail:${row.id}:${thumbnailVersion}`
			: null,
		folderId: row.folderId,
		public: row.public,
		protected: row.hasPassword || row.hasInheritedPassword,
		viewCount,
		commentCount: Number(row.commentCount),
		reactionCount: Number(row.reactionCount),
		upload:
			row.uploadVideoId && row.uploadPhase !== "complete"
				? {
						uploaded: Number(row.uploadUploaded ?? 0),
						total: Number(row.uploadTotal ?? 0),
						phase: row.uploadPhase ?? "uploading",
						processingProgress: Number(row.processingProgress ?? 0),
						processingMessage: row.processingMessage,
						processingError: row.processingError ? "Processing failed" : null,
					}
				: null,
		ownedByCurrentUser: row.ownerId === currentUserId,
	};
};

const withMappedErrors = <A, E, R>(effect: Effect.Effect<A, E, R>) =>
	effect.pipe(
		Effect.catchTags({
			DatabaseError: () => Effect.fail(new HttpApiError.InternalServerError()),
			NoSuchElementException: () => Effect.fail(new HttpApiError.NotFound()),
			PolicyDenied: () => Effect.fail(new HttpApiError.Forbidden()),
			S3Error: () => Effect.fail(new HttpApiError.InternalServerError()),
			StorageError: () => Effect.fail(new HttpApiError.InternalServerError()),
			UnknownException: () =>
				Effect.fail(new HttpApiError.InternalServerError()),
			VerifyVideoPasswordError: () => Effect.fail(new HttpApiError.Forbidden()),
			VideoNotFoundError: () => Effect.fail(new HttpApiError.NotFound()),
		}),
	);

const getMobileThumbnailUrl = Effect.fn("Mobile.getThumbnailUrl")(function* (
	videoId: Video.VideoId,
) {
	const repo = yield* VideosRepo;
	const storage = yield* Storage;
	const viewer = yield* Effect.serviceOption(CurrentUser);
	const maybeVideo = yield* repo.getById(videoId);
	if (Option.isNone(maybeVideo)) return null;

	const [video] = maybeVideo.value;
	const viewerIsOwner = Option.exists(
		viewer,
		(user) => user.id === video.ownerId,
	);
	const linkExpiresAt = unwrapOptionalValue(video.linkExpiresAt);
	const linkExpiryAction = unwrapOptionalValue(video.linkExpiryAction);
	let viewerHasMemberAccess = false;
	if (
		!viewerIsOwner &&
		linkExpiresAt !== null &&
		linkExpiryAction !== "delete" &&
		Option.isSome(viewer)
	) {
		const videosPolicy = yield* VideosPolicy;
		viewerHasMemberAccess = yield* videosPolicy.hasExplicitMemberAccess(video);
	}
	const validity = capValidityToLinkExpiry(
		{ expiresIn: DEFAULT_SIGNED_URL_EXPIRES_SECONDS },
		{
			linkExpiresAt,
			linkExpiryAction,
			viewerIsOwner,
			viewerHasMemberAccess,
		},
	);
	if (!validity) return null;
	const [bucket] = yield* storage.getAccessForVideo(video);
	const publishedThumbnail =
		getCustomThumbnailKey({
			id: video.id,
			ownerId: video.ownerId,
			metadata: Option.getOrNull(video.metadata),
		}) ?? getPublishedRecordingThumbnailKey(video);
	if (publishedThumbnail) {
		return yield* bucket.getSignedObjectUrl(publishedThumbnail, validity);
	}
	const response = yield* bucket.listObjects({
		prefix: `${video.ownerId}/${video.id}/`,
	});
	const thumbnailKey = findScreenshotObjectKey(response.Contents ?? []);
	if (!thumbnailKey) return null;
	return yield* bucket.getSignedObjectUrl(thumbnailKey, validity);
});

const ensureNotTorExit = Effect.fn("Mobile.ensureNotTorExit")(function* (
	surface: TorExitSurface,
	headers: Headers,
) {
	if (yield* Effect.promise(() => shouldRefuseTorExit(surface, headers))) {
		return yield* Effect.fail(new HttpApiError.Forbidden());
	}
});

const ensureEmailSignInAllowed = Effect.fn("Mobile.ensureEmailSignInAllowed")(
	function* (email: string) {
		if (!isEmailShape(email)) {
			return yield* Effect.fail(new HttpApiError.BadRequest());
		}

		if (
			isEmailBlockedFromSignup(email, serverEnv().CAP_BLOCKED_SIGNUP_DOMAINS)
		) {
			return yield* Effect.fail(new HttpApiError.Forbidden());
		}

		const allowedDomains = serverEnv().CAP_ALLOWED_SIGNUP_DOMAINS;
		if (!allowedDomains) return;

		const database = yield* Database;
		const [existingUser] = yield* database.use((db) =>
			db
				.select({ id: Db.users.id })
				.from(Db.users)
				.where(eq(Db.users.email, email))
				.limit(1),
		);

		if (!existingUser && !isEmailAllowedForSignup(email, allowedDomains)) {
			return yield* Effect.fail(new HttpApiError.Forbidden());
		}
	},
);

// Runs after the per-email rate limit because it can make a DNS lookup.
const ensureNotDisposableSignup = Effect.fn("Mobile.ensureNotDisposableSignup")(
	function* (email: string) {
		const disposable = yield* Effect.tryPromise({
			try: () => isDisposableEmailSignup(email),
			catch: () => new HttpApiError.InternalServerError(),
		});
		if (disposable) {
			return yield* Effect.fail(new HttpApiError.Forbidden());
		}
	},
);

const ensureAccountDeletionNotPending = Effect.fn(
	"Mobile.ensureAccountDeletionNotPending",
)(function* (identity: { userId?: User.UserId; email?: string }) {
	const pending = yield* Effect.tryPromise({
		try: () => hasPendingAccountDeletion(identity),
		catch: () => new HttpApiError.InternalServerError(),
	});
	if (pending) {
		return yield* Effect.fail(new HttpApiError.Forbidden());
	}
});

const createMobileApiKey = Effect.fn("Mobile.createMobileApiKey")(function* (
	userId: User.UserId,
) {
	yield* ensureAccountDeletionNotPending({ userId });
	const database = yield* Database;
	const apiKey = newAuthApiKey();
	yield* database.use((db) =>
		db.transaction(async (tx) => {
			await tx
				.delete(Db.authApiKeys)
				.where(
					and(
						eq(Db.authApiKeys.userId, userId),
						eq(Db.authApiKeys.source, "mobile"),
					),
				);
			await tx.insert(Db.authApiKeys).values({
				id: apiKey.id,
				userId,
				source: "mobile",
			});
		}),
	);

	return {
		type: "api_key" as const,
		apiKey: apiKey.token,
		userId,
	};
});

const requestEmailSession = Effect.fn("Mobile.requestEmailSession")(function* (
	rawEmail: string,
	headers: Headers,
) {
	const email = normalizeSignInEmail(rawEmail);
	if (!email) return yield* Effect.fail(new HttpApiError.BadRequest());
	yield* ensureNotTorExit("mobile-email-session", headers);
	yield* ensureEmailSignInAllowed(email);
	yield* ensureAccountDeletionNotPending({ email });

	if (yield* Effect.promise(() => isEmailCodeSendLimited(email, headers))) {
		return yield* Effect.fail(new Mobile.MobileTooManyRequests());
	}
	yield* ensureNotDisposableSignup(email);

	const code = crypto.randomInt(100000, 1000000).toString();
	const token = hashEmailCode(code);
	const expires = new Date(Date.now() + emailCodeTtlMs);
	const identifier = getMobileEmailVerificationIdentifier(email);
	const database = yield* Database;

	yield* database.use(async (db) => {
		const [existingToken] = await db
			.select({ identifier: Db.verificationTokens.identifier })
			.from(Db.verificationTokens)
			.where(eq(Db.verificationTokens.identifier, identifier))
			.limit(1);

		if (existingToken) {
			await db
				.update(Db.verificationTokens)
				.set({ token, expires })
				.where(eq(Db.verificationTokens.identifier, identifier));
			return;
		}

		await db.insert(Db.verificationTokens).values({
			identifier,
			token,
			expires,
		});
	});

	yield* Effect.tryPromise({
		try: () => sendMobileEmailCode(email, code),
		catch: () => new HttpApiError.InternalServerError(),
	});

	return { success: true as const };
});

const verifyEmailSession = Effect.fn("Mobile.verifyEmailSession")(function* (
	{
		email: rawEmail,
		code: rawCode,
	}: (typeof Mobile.MobileEmailSessionVerifyInput)["Type"],
	headers: Headers,
) {
	const email = normalizeSignInEmail(rawEmail);
	const code = rawCode.trim();

	if (!email || !isEmailShape(email) || !emailCodePattern.test(code)) {
		return yield* Effect.fail(new HttpApiError.BadRequest());
	}

	yield* ensureNotTorExit("mobile-email-session", headers);
	yield* ensureEmailSignInAllowed(email);
	yield* ensureAccountDeletionNotPending({ email });

	if (yield* Effect.promise(() => isEmailCodeVerifyLimited(email, headers))) {
		return yield* Effect.fail(new Mobile.MobileTooManyRequests());
	}
	yield* ensureNotDisposableSignup(email);

	const database = yield* Database;
	const tokens = emailCodeHashes(code);
	const identifier = getMobileEmailVerificationIdentifier(email);
	const verificationStatus = yield* database.use(async (db) => {
		const [verificationToken] = await db
			.select()
			.from(Db.verificationTokens)
			.where(eq(Db.verificationTokens.identifier, identifier))
			.limit(1);

		if (!verificationToken) return "missing" as const;

		const claim = await db
			.delete(Db.verificationTokens)
			.where(
				and(
					eq(Db.verificationTokens.identifier, verificationToken.identifier),
					eq(Db.verificationTokens.token, verificationToken.token),
				),
			);

		if (getAffectedRows(claim) !== 1) return "used" as const;
		if (verificationToken.expires.valueOf() < Date.now()) {
			return "expired" as const;
		}
		if (!tokens.includes(verificationToken.token)) return "invalid" as const;
		return "verified" as const;
	});

	if (verificationStatus !== "verified") {
		return yield* Effect.fail(new HttpApiError.Forbidden());
	}

	const user = yield* Effect.tryPromise({
		try: () => createOrUpdateEmailUser(email, headers),
		catch: () => new HttpApiError.InternalServerError(),
	});

	return yield* createMobileApiKey(User.UserId.make(user.id));
});

const requestAccountDeletion = Effect.fn("Mobile.requestAccountDeletion")(
	function* () {
		const user = yield* CurrentUser;
		yield* Effect.tryPromise({
			try: () =>
				createAccountDeletionRequest({
					user: {
						id: user.id,
						email: user.email,
					},
				}),
			catch: () => new HttpApiError.InternalServerError(),
		});

		const database = yield* Database;
		yield* database.use((db) =>
			db.transaction((tx) => revokeAllCredentials(tx, user.id)),
		);

		return { success: true as const };
	},
);

const getBlockedUserIds = (preferences: unknown) => {
	const value = getMetadataRecord(preferences).blockedUserIds;
	if (!Array.isArray(value)) return [];
	return Array.from(
		new Set(
			value.flatMap((userId) =>
				typeof userId === "string" && userId.length > 0
					? [User.UserId.make(userId)]
					: [],
			),
		),
	);
};

// Stored as the web's "pause" flags, so email, the web bell and the app share one setting.
const notificationPauseKeys = {
	comments: "pauseComments",
	replies: "pauseReplies",
	views: "pauseViews",
	anonymousViews: "pauseAnonViews",
	reactions: "pauseReactions",
} as const satisfies Record<keyof MobileNotificationPreferences, string>;

const notificationPreferenceKeys = Object.keys(
	notificationPauseKeys,
) as (keyof MobileNotificationPreferences)[];

const toMobileNotificationPreferences = (
	preferences: unknown,
): MobileNotificationPreferences => {
	const stored = getMetadataRecord(
		getMetadataRecord(preferences).notifications,
	);
	return {
		comments: stored.pauseComments !== true,
		replies: stored.pauseReplies !== true,
		views: stored.pauseViews !== true,
		anonymousViews: stored.pauseAnonViews !== true,
		reactions: stored.pauseReactions !== true,
	};
};

const getNotificationPreferences = Effect.fn(
	"Mobile.getNotificationPreferences",
)(function* () {
	const user = yield* CurrentUser;
	const database = yield* Database;
	const [row] = yield* database.use((db) =>
		db
			.select({ preferences: Db.users.preferences })
			.from(Db.users)
			.where(eq(Db.users.id, user.id))
			.limit(1),
	);
	if (!row) return yield* Effect.fail(new HttpApiError.NotFound());
	return toMobileNotificationPreferences(row.preferences);
});

const updateNotificationPreferences = Effect.fn(
	"Mobile.updateNotificationPreferences",
)(function* (input: MobileNotificationPreferencesInput) {
	const user = yield* CurrentUser;
	const patch: Record<string, boolean> = {};
	for (const key of notificationPreferenceKeys) {
		const enabled = input[key];
		if (enabled !== undefined) patch[notificationPauseKeys[key]] = !enabled;
	}
	if (Object.keys(patch).length > 0) {
		const defaults = Object.fromEntries(
			Object.values(notificationPauseKeys).map((key) => [key, false]),
		);
		const database = yield* Database;
		// One statement so a concurrent web change to another flag isn't lost, and every
		// flag stays present for the web settings schema.
		yield* database.use((db) =>
			db
				.update(Db.users)
				.set({
					preferences: sql`JSON_SET(${userPreferencesObject()}, '$.notifications', JSON_MERGE_PATCH(CAST(${JSON.stringify(defaults)} AS JSON), IF(JSON_TYPE(JSON_EXTRACT(${Db.users.preferences}, '$.notifications')) = 'OBJECT', JSON_EXTRACT(${Db.users.preferences}, '$.notifications'), JSON_OBJECT()), CAST(${JSON.stringify(patch)} AS JSON)))`,
				})
				.where(eq(Db.users.id, user.id)),
		);
	}
	return yield* getNotificationPreferences();
});

const MAX_PUSH_TOKENS_PER_USER = 10;

const registerPushToken = Effect.fn("Mobile.registerPushToken")(function* (
	input: MobilePushTokenInput,
	authorization: string | undefined,
) {
	const user = yield* CurrentUser;
	const apiKey = parseBearerToken(authorization);
	if (!apiKey) return yield* Effect.fail(new HttpApiError.BadRequest());
	const database = yield* Database;
	const token = input.token.toLowerCase();
	const sessionHash = pushSessionHash(apiKey);
	yield* database.use(async (db) => {
		// A token belongs to one install; signing in as someone else on the same phone moves it.
		await db
			.insert(Db.mobilePushTokens)
			.values({
				id: nanoId(),
				userId: user.id,
				token,
				sessionHash,
				environment: input.environment,
			})
			.onDuplicateKeyUpdate({
				set: { userId: user.id, sessionHash, environment: input.environment },
			});
		const stale = await db
			.select({ id: Db.mobilePushTokens.id })
			.from(Db.mobilePushTokens)
			.where(eq(Db.mobilePushTokens.userId, user.id))
			.orderBy(
				desc(Db.mobilePushTokens.updatedAt),
				desc(Db.mobilePushTokens.id),
			)
			.limit(1000)
			.offset(MAX_PUSH_TOKENS_PER_USER);
		if (stale.length > 0) {
			await db.delete(Db.mobilePushTokens).where(
				inArray(
					Db.mobilePushTokens.id,
					stale.map((row) => row.id),
				),
			);
		}
	});
	return { success: true as const };
});

const removePushToken = Effect.fn("Mobile.removePushToken")(function* (
	token: string,
) {
	const user = yield* CurrentUser;
	const database = yield* Database;
	yield* database.use((db) =>
		db
			.delete(Db.mobilePushTokens)
			.where(
				and(
					eq(Db.mobilePushTokens.token, token.toLowerCase()),
					eq(Db.mobilePushTokens.userId, user.id),
				),
			),
	);
	return { success: true as const };
});

const getCurrentBlockedUserIds = Effect.fn("Mobile.getBlockedUserIds")(
	function* () {
		const user = yield* CurrentUser;
		const database = yield* Database;
		const [row] = yield* database.use((db) =>
			db
				.select({ preferences: Db.users.preferences })
				.from(Db.users)
				.where(eq(Db.users.id, user.id))
				.limit(1),
		);
		return getBlockedUserIds(row?.preferences);
	},
);

const blockMobileUser = Effect.fn("Mobile.blockUser")(function* (
	blockedUserId: User.UserId,
) {
	const user = yield* CurrentUser;
	if (blockedUserId === user.id) {
		return yield* Effect.fail(new HttpApiError.BadRequest());
	}

	const database = yield* Database;
	const [blockedUser] = yield* database.use((db) =>
		db
			.select({ id: Db.users.id })
			.from(Db.users)
			.where(eq(Db.users.id, blockedUserId))
			.limit(1),
	);
	if (!blockedUser) {
		return yield* Effect.fail(new HttpApiError.NotFound());
	}

	const currentUserFound = yield* database.use((db) =>
		db.transaction(async (tx) => {
			const [currentUser] = await tx
				.select({ preferences: Db.users.preferences })
				.from(Db.users)
				.where(eq(Db.users.id, user.id))
				.for("update");
			if (!currentUser) return false;

			const blockedUserIds = getBlockedUserIds(currentUser.preferences);
			if (!blockedUserIds.includes(blockedUserId)) {
				blockedUserIds.push(blockedUserId);
				await tx
					.update(Db.users)
					.set({
						preferences: sql`JSON_SET(${userPreferencesObject()}, '$.blockedUserIds', CAST(${JSON.stringify(blockedUserIds)} AS JSON))`,
					})
					.where(eq(Db.users.id, user.id));
			}
			return true;
		}),
	);
	if (!currentUserFound) {
		return yield* Effect.fail(new HttpApiError.NotFound());
	}

	return { success: true as const };
});

const getAccessibleOrganizations = Effect.fn(
	"Mobile.getAccessibleOrganizations",
)(function* (userId: User.UserId) {
	const database = yield* Database;
	const imageUploads = yield* ImageUploads;

	const columns = {
		id: Db.organizations.id,
		name: Db.organizations.name,
		ownerId: Db.organizations.ownerId,
		iconUrl: Db.organizations.iconUrl,
		role: Db.organizationMembers.role,
	};
	// An OR across owner and membership scans every organization row, so each
	// side uses its own index. Member rows skip owned organizations to return
	// the same rows as the single query did.
	const [ownedRows, memberRows] = yield* Effect.all(
		[
			database.use((db) =>
				db
					.select(columns)
					.from(Db.organizations)
					.leftJoin(
						Db.organizationMembers,
						and(
							eq(Db.organizationMembers.organizationId, Db.organizations.id),
							eq(Db.organizationMembers.userId, userId),
						),
					)
					.where(
						and(
							eq(Db.organizations.ownerId, userId),
							isNull(Db.organizations.tombstoneAt),
						),
					),
			),
			database.use((db) =>
				db
					.select(columns)
					.from(Db.organizationMembers)
					.innerJoin(
						Db.organizations,
						eq(Db.organizations.id, Db.organizationMembers.organizationId),
					)
					.where(
						and(
							eq(Db.organizationMembers.userId, userId),
							isNull(Db.organizations.tombstoneAt),
							ne(Db.organizations.ownerId, userId),
						),
					),
			),
		],
		{ concurrency: 2 },
	);
	const rows = [...ownedRows, ...memberRows];

	return yield* Effect.forEach(
		rows,
		(row) =>
			Effect.gen(function* () {
				const role: MobileOrganization["role"] =
					row.ownerId === userId ? "owner" : (row.role ?? "member");
				const iconUrl = row.iconUrl
					? yield* imageUploads.resolveImageUrl(row.iconUrl)
					: null;

				return {
					id: row.id,
					name: row.name,
					iconUrl,
					role,
				};
			}),
		{ concurrency: 5 },
	);
});

const getAccessibleSpaces = Effect.fn("Mobile.getAccessibleSpaces")(function* (
	organization: MobileOrganization,
) {
	const user = yield* CurrentUser;
	const database = yield* Database;
	const rows = yield* database.use((db) => {
		const membership = db
			.select({ role: Db.spaceMembers.role })
			.from(Db.spaceMembers)
			.where(
				and(
					eq(Db.spaceMembers.spaceId, Db.spaces.id),
					eq(Db.spaceMembers.userId, user.id),
				),
			)
			.limit(1);

		return db
			.select({
				id: Db.spaces.id,
				name: Db.spaces.name,
				privacy: Db.spaces.privacy,
				createdById: Db.spaces.createdById,
				memberRole: sql<"admin" | "member" | null>`(${membership})`,
				hasPassword: sql<boolean>`${Db.spaces.password} IS NOT NULL`.mapWith(
					Boolean,
				),
			})
			.from(Db.spaces)
			.where(
				and(
					eq(Db.spaces.organizationId, organization.id),
					or(
						eq(Db.spaces.createdById, user.id),
						eq(Db.spaces.privacy, "Public"),
						exists(membership),
					),
				),
			);
	});

	const spaces = rows.map((row) => {
		const role = row.createdById === user.id ? "admin" : row.memberRole;
		return {
			id: row.id,
			name: row.name,
			iconUrl: null,
			kind: "space" as const,
			privacy: row.privacy,
			role,
			canManage:
				organization.role === "owner" ||
				organization.role === "admin" ||
				role === "admin",
			hasPassword: row.hasPassword,
		};
	});
	const organizationSpace: MobileSpace = {
		id: organization.id,
		name: `All ${organization.name}`,
		iconUrl: organization.iconUrl,
		kind: "organization",
		privacy: "Public",
		role: organization.role,
		canManage: organization.role === "owner" || organization.role === "admin",
		hasPassword: false,
	};

	return [organizationSpace, ...spaces] satisfies MobileSpace[];
});

const getSelectedSpace = Effect.fn("Mobile.getSelectedSpace")(function* (
	spaceId: string | undefined,
) {
	if (!spaceId) return null;

	const user = yield* CurrentUser;
	const database = yield* Database;
	const [organization] = yield* database.use((db) =>
		db
			.select({
				id: Db.organizations.id,
				name: Db.organizations.name,
				ownerId: Db.organizations.ownerId,
				memberRole: Db.organizationMembers.role,
			})
			.from(Db.organizations)
			.leftJoin(
				Db.organizationMembers,
				and(
					eq(Db.organizationMembers.organizationId, Db.organizations.id),
					eq(Db.organizationMembers.userId, user.id),
				),
			)
			.where(
				and(
					eq(Db.organizations.id, user.activeOrganizationId),
					isNull(Db.organizations.tombstoneAt),
					or(
						eq(Db.organizations.ownerId, user.id),
						eq(Db.organizationMembers.userId, user.id),
					),
				),
			)
			.limit(1),
	);
	if (!organization) {
		return yield* Effect.fail(new HttpApiError.Forbidden());
	}
	const organizationRole: MobileOrganization["role"] =
		organization.ownerId === user.id
			? "owner"
			: (organization.memberRole ?? "member");
	if (spaceId === organization.id) {
		return {
			id: organization.id,
			name: `All ${organization.name}`,
			iconUrl: null,
			kind: "organization" as const,
			privacy: "Public" as const,
			role: organizationRole,
			canManage: organizationRole === "owner" || organizationRole === "admin",
			hasPassword: false,
		};
	}
	const selectedSpaceId = Space.SpaceId.make(spaceId);

	const [space] = yield* database.use((db) => {
		const membership = db
			.select({ role: Db.spaceMembers.role })
			.from(Db.spaceMembers)
			.where(
				and(
					eq(Db.spaceMembers.spaceId, Db.spaces.id),
					eq(Db.spaceMembers.userId, user.id),
				),
			)
			.limit(1);

		return db
			.select({
				id: Db.spaces.id,
				name: Db.spaces.name,
				privacy: Db.spaces.privacy,
				createdById: Db.spaces.createdById,
				memberRole: sql<"admin" | "member" | null>`(${membership})`,
				hasPassword: sql<boolean>`${Db.spaces.password} IS NOT NULL`.mapWith(
					Boolean,
				),
			})
			.from(Db.spaces)
			.where(
				and(
					eq(Db.spaces.id, selectedSpaceId),
					eq(Db.spaces.organizationId, organization.id),
					or(
						eq(Db.spaces.createdById, user.id),
						eq(Db.spaces.privacy, "Public"),
						exists(membership),
					),
				),
			)
			.limit(1);
	});
	if (!space) return yield* Effect.fail(new HttpApiError.Forbidden());
	const role = space.createdById === user.id ? "admin" : space.memberRole;
	return {
		id: space.id,
		name: space.name,
		iconUrl: null,
		kind: "space" as const,
		privacy: space.privacy,
		role,
		canManage:
			organizationRole === "owner" ||
			organizationRole === "admin" ||
			role === "admin",
		hasPassword: space.hasPassword,
	};
});

const getRootFolders = Effect.fn("Mobile.getRootFolders")(function* (
	organizationId: Organisation.OrganisationId,
) {
	const user = yield* CurrentUser;
	const database = yield* Database;

	const rows = yield* database.use((db) => {
		const videoCount = db
			.select({ value: count() })
			.from(Db.videos)
			.where(
				and(
					eq(Db.videos.folderId, Db.folders.id),
					eq(Db.videos.ownerId, user.id),
					eq(Db.videos.orgId, organizationId),
				),
			);

		return db
			.select({
				id: Db.folders.id,
				name: Db.folders.name,
				color: Db.folders.color,
				parentId: Db.folders.parentId,
				videoCount: sql<number>`(${videoCount})`.mapWith(Number),
			})
			.from(Db.folders)
			.where(
				and(
					eq(Db.folders.organizationId, organizationId),
					eq(Db.folders.createdById, user.id),
					isNull(Db.folders.parentId),
					isNull(Db.folders.spaceId),
				),
			);
	});

	return rows satisfies MobileFolder[];
});

const getSpaceRootFolders = Effect.fn("Mobile.getSpaceRootFolders")(function* (
	space: MobileSpace,
) {
	const user = yield* CurrentUser;
	const database = yield* Database;
	const rows = yield* database.use((db) => {
		const videoCount =
			space.kind === "organization"
				? db
						.select({ value: count() })
						.from(Db.sharedVideos)
						.where(
							and(
								eq(Db.sharedVideos.folderId, Db.folders.id),
								eq(Db.sharedVideos.organizationId, user.activeOrganizationId),
							),
						)
				: db
						.select({ value: count() })
						.from(Db.spaceVideos)
						.where(
							and(
								eq(Db.spaceVideos.folderId, Db.folders.id),
								eq(Db.spaceVideos.spaceId, space.id),
							),
						);

		return db
			.select({
				id: Db.folders.id,
				name: Db.folders.name,
				color: Db.folders.color,
				parentId: Db.folders.parentId,
				videoCount: sql<number>`(${videoCount})`.mapWith(Number),
			})
			.from(Db.folders)
			.where(
				and(
					eq(Db.folders.organizationId, user.activeOrganizationId),
					eq(Db.folders.spaceId, space.id),
					isNull(Db.folders.parentId),
				),
			);
	});

	return rows satisfies MobileFolder[];
});

const hasOrganizationAccess = Effect.fn("Mobile.hasOrganizationAccess")(
	function* (organizationId: Organisation.OrganisationId) {
		const user = yield* CurrentUser;
		const database = yield* Database;
		const [row] = yield* database.use((db) =>
			db
				.select({ id: Db.organizations.id })
				.from(Db.organizations)
				.leftJoin(
					Db.organizationMembers,
					and(
						eq(Db.organizationMembers.organizationId, Db.organizations.id),
						eq(Db.organizationMembers.userId, user.id),
					),
				)
				.where(
					and(
						eq(Db.organizations.id, organizationId),
						isNull(Db.organizations.tombstoneAt),
						or(
							eq(Db.organizations.ownerId, user.id),
							eq(Db.organizationMembers.userId, user.id),
						),
					),
				)
				.limit(1),
		);

		return Boolean(row);
	},
);

const assertOrganizationAccess = Effect.fn("Mobile.assertOrganizationAccess")(
	function* (organizationId: Organisation.OrganisationId) {
		if (!(yield* hasOrganizationAccess(organizationId))) {
			return yield* Effect.fail(new HttpApiError.Forbidden());
		}
	},
);

const getOrganizationSettings = Effect.fn("Mobile.getOrganizationSettings")(
	function* () {
		const user = yield* CurrentUser;
		const database = yield* Database;
		const imageUploads = yield* ImageUploads;
		const [row] = yield* database.use((db) =>
			db
				.select({
					id: Db.organizations.id,
					name: Db.organizations.name,
					ownerId: Db.organizations.ownerId,
					memberRole: Db.organizationMembers.role,
					iconUrl: Db.organizations.iconUrl,
					allowedEmailDomain: Db.organizations.allowedEmailDomain,
					customDomain: Db.organizations.customDomain,
					domainVerified: Db.organizations.domainVerified,
				})
				.from(Db.organizations)
				.leftJoin(
					Db.organizationMembers,
					and(
						eq(Db.organizationMembers.organizationId, Db.organizations.id),
						eq(Db.organizationMembers.userId, user.id),
					),
				)
				.where(
					and(
						eq(Db.organizations.id, user.activeOrganizationId),
						isNull(Db.organizations.tombstoneAt),
						or(
							eq(Db.organizations.ownerId, user.id),
							eq(Db.organizationMembers.userId, user.id),
						),
					),
				)
				.limit(1),
		);

		if (!row) return yield* Effect.fail(new HttpApiError.NotFound());

		const role: MobileOrganizationSettings["role"] =
			row.ownerId === user.id ? "owner" : (row.memberRole ?? "member");
		const iconUrl = row.iconUrl
			? yield* imageUploads.resolveImageUrl(row.iconUrl)
			: null;

		return {
			id: row.id,
			name: row.name,
			role,
			canManage: role === "owner" || role === "admin",
			iconUrl,
			allowedEmailDomain: row.allowedEmailDomain || null,
			customDomain: row.customDomain,
			domainVerified: Boolean(row.domainVerified),
		};
	},
);

const assertOrganizationSettingsManager = Effect.fn(
	"Mobile.assertOrganizationSettingsManager",
)(function* () {
	const settings = yield* getOrganizationSettings();
	if (!settings.canManage) {
		return yield* Effect.fail(new HttpApiError.Forbidden());
	}
	return settings;
});

const normalizeAllowedEmailDomain = (value: string | null) => {
	if (!value?.trim()) return null;
	if (value.length > 255) return undefined;
	const entries = value.split(",").map((entry) => entry.trim().toLowerCase());
	if (
		entries.some((entry) => !isEmailShape(entry) && !domainPattern.test(entry))
	) {
		return undefined;
	}
	return entries.join(", ");
};

const updateOrganizationSettings = Effect.fn(
	"Mobile.updateOrganizationSettings",
)(function* (input: MobileOrganizationSettingsInput) {
	const settings = yield* assertOrganizationSettingsManager();
	const name = input.name.trim();
	const allowedEmailDomain = normalizeAllowedEmailDomain(
		input.allowedEmailDomain,
	);
	if (!name || name.length > 255 || allowedEmailDomain === undefined) {
		return yield* Effect.fail(new HttpApiError.BadRequest());
	}

	const database = yield* Database;
	yield* database.use((db) =>
		db
			.update(Db.organizations)
			.set({ name, allowedEmailDomain })
			.where(eq(Db.organizations.id, settings.id)),
	);
	yield* Effect.sync(() => {
		revalidatePath("/dashboard/caps");
		revalidatePath("/dashboard/settings/organization");
	});
	return yield* getOrganizationSettings();
});

const decodeMobileImage = (
	input: MobileOrganizationIconInput | MobileProfileImageInput,
) => {
	const contentType = input.contentType.toLowerCase();
	const extension = input.fileName.split(".").at(-1)?.toLowerCase();
	const validExtension =
		contentType === "image/png"
			? extension === "png"
			: extension === "jpg" || extension === "jpeg";
	if (
		!mobileImageTypes.has(contentType) ||
		!validExtension ||
		input.fileName.includes("/") ||
		input.fileName.includes("\\") ||
		input.fileName.length === 0 ||
		input.fileName.length > 255 ||
		input.data.length === 0 ||
		input.data.length > Math.ceil((mobileImageMaxBytes * 4) / 3) + 4 ||
		input.data.length % 4 !== 0 ||
		!/^[A-Za-z0-9+/]*={0,2}$/.test(input.data)
	) {
		return null;
	}

	const data = new Uint8Array(Buffer.from(input.data, "base64"));
	const isPng =
		data.length >= 8 &&
		data[0] === 0x89 &&
		data[1] === 0x50 &&
		data[2] === 0x4e &&
		data[3] === 0x47 &&
		data[4] === 0x0d &&
		data[5] === 0x0a &&
		data[6] === 0x1a &&
		data[7] === 0x0a;
	const isJpeg =
		data.length >= 3 &&
		data[0] === 0xff &&
		data[1] === 0xd8 &&
		data[2] === 0xff;
	if (
		data.length === 0 ||
		data.length > mobileImageMaxBytes ||
		(contentType === "image/png" ? !isPng : !isJpeg)
	) {
		return null;
	}

	return { contentType, data, fileName: input.fileName };
};

const updateOrganizationIcon = Effect.fn("Mobile.updateOrganizationIcon")(
	function* (input: MobileOrganizationIconInput | null) {
		const settings = yield* assertOrganizationSettingsManager();
		const image = input ? decodeMobileImage(input) : null;
		if (input && !image) {
			return yield* Effect.fail(new HttpApiError.BadRequest());
		}

		const database = yield* Database;
		const imageUploads = yield* ImageUploads;
		const [organization] = yield* database.use((db) =>
			db
				.select({ iconUrl: Db.organizations.iconUrl })
				.from(Db.organizations)
				.where(eq(Db.organizations.id, settings.id))
				.limit(1),
		);
		if (!organization) {
			return yield* Effect.fail(new HttpApiError.NotFound());
		}

		yield* imageUploads.applyUpdate({
			payload: Option.fromNullable(image),
			existing: Option.fromNullable(organization.iconUrl),
			keyPrefix: `organizations/${settings.id}`,
			update: (db, iconUrl) =>
				db
					.update(Db.organizations)
					.set({ iconUrl })
					.where(eq(Db.organizations.id, settings.id)),
		});
		yield* Effect.sync(() => {
			revalidatePath("/dashboard/caps");
			revalidatePath("/dashboard/settings/organization");
		});
		return yield* getOrganizationSettings();
	},
);

const getMobileUser = Effect.fn("Mobile.getUser")(function* () {
	const user = yield* CurrentUser;
	const database = yield* Database;
	const imageUploads = yield* ImageUploads;
	const [userRow] = yield* database.use((db) =>
		db
			.select({
				id: Db.users.id,
				name: Db.users.name,
				lastName: Db.users.lastName,
				email: Db.users.email,
				image: Db.users.image,
				activeOrganizationId: Db.users.activeOrganizationId,
			})
			.from(Db.users)
			.where(eq(Db.users.id, user.id))
			.limit(1),
	);
	if (!userRow) return yield* Effect.fail(new HttpApiError.Unauthorized());

	const imageUrl = userRow.image
		? yield* imageUploads.resolveImageUrl(userRow.image)
		: null;
	return {
		id: userRow.id,
		name: userRow.name,
		lastName: userRow.lastName,
		email: userRow.email,
		imageUrl,
		activeOrganizationId: userRow.activeOrganizationId,
	};
});

const updateProfile = Effect.fn("Mobile.updateProfile")(function* (
	input: MobileProfileInput,
) {
	const user = yield* CurrentUser;
	const name = input.name.trim();
	const lastName = input.lastName?.trim() || null;
	if (!name || name.length > 255 || (lastName?.length ?? 0) > 255) {
		return yield* Effect.fail(new HttpApiError.BadRequest());
	}

	const database = yield* Database;
	yield* database.use((db) =>
		db.update(Db.users).set({ name, lastName }).where(eq(Db.users.id, user.id)),
	);
	yield* Effect.sync(() => {
		revalidatePath("/dashboard/caps");
		revalidatePath("/dashboard/settings/account");
	});
	return yield* getMobileUser();
});

const updateProfileImage = Effect.fn("Mobile.updateProfileImage")(function* (
	input: MobileProfileImageInput | null,
) {
	const user = yield* CurrentUser;
	const image = input ? decodeMobileImage(input) : null;
	if (input && !image) {
		return yield* Effect.fail(new HttpApiError.BadRequest());
	}

	const imageUploads = yield* ImageUploads;
	yield* imageUploads.applyUpdate({
		payload: Option.fromNullable(image),
		existing: user.iconUrlOrKey,
		keyPrefix: `users/${user.id}`,
		update: (db, imageUrl) =>
			db
				.update(Db.users)
				.set({ image: imageUrl })
				.where(eq(Db.users.id, user.id)),
	});
	yield* Effect.sync(() => {
		revalidatePath("/dashboard/caps");
		revalidatePath("/dashboard/settings/account");
	});
	return yield* getMobileUser();
});

const getBootstrap = Effect.fn("Mobile.getBootstrap")(function* () {
	const user = yield* CurrentUser;
	const mobileUser = yield* getMobileUser();

	let organizations = yield* getAccessibleOrganizations(user.id);
	let activeOrganization =
		organizations.find((org) => org.id === mobileUser.activeOrganizationId) ??
		null;
	// Folder, analytics and import routes use the stored active organization,
	// so it has to match the one the app shows. An account with no
	// organization gets a personal one, as signup and desktop uploads do.
	if (!activeOrganization) {
		const database = yield* Database;
		const fallback = yield* database.use((db) =>
			resolveOrCreateActiveOrganization(db, {
				id: user.id,
				activeOrganizationId: mobileUser.activeOrganizationId,
			}),
		);
		if (organizations.length === 0 && fallback)
			organizations = yield* getAccessibleOrganizations(user.id);
		activeOrganization =
			organizations.find((org) => org.id === fallback?.id) ??
			organizations[0] ??
			null;
	}
	const activeOrganizationId = activeOrganization?.id ?? null;
	const [rootFolders, spaces] = activeOrganization
		? yield* Effect.all([
				getRootFolders(activeOrganization.id),
				getAccessibleSpaces(activeOrganization),
			])
		: [[], []];
	return {
		user: {
			...mobileUser,
			activeOrganizationId: activeOrganizationId ?? user.activeOrganizationId,
		},
		organizations,
		activeOrganizationId,
		rootFolders,
		spaces,
	};
});

const getCapLocations = Effect.fn("Mobile.getCapLocations")(function* ({
	folderId,
	page,
	limit,
	space,
}: {
	folderId: Folder.FolderId | null;
	page: number;
	limit: number;
	space: MobileSpace | null;
}) {
	const user = yield* CurrentUser;
	const database = yield* Database;
	const offset = (page - 1) * limit;

	if (!space) {
		const folderFilter = folderId
			? eq(Db.videos.folderId, folderId)
			: isNull(Db.videos.folderId);
		const collectionWhereClause = and(
			eq(Db.videos.ownerId, user.id),
			eq(Db.videos.orgId, user.activeOrganizationId),
			isNull(Db.organizations.tombstoneAt),
		);
		const whereClause = and(collectionWhereClause, folderFilter);
		const [locations, [countRow]] = yield* Effect.all(
			[
				database.use((db) =>
					db
						.select({ id: Db.videos.id, folderId: Db.videos.folderId })
						.from(Db.videos)
						.leftJoin(
							Db.organizations,
							eq(Db.videos.orgId, Db.organizations.id),
						)
						.where(whereClause)
						.orderBy(desc(Db.videos.effectiveCreatedAt))
						.limit(limit)
						.offset(offset),
				),
				database.use((db) =>
					db
						.select({
							total:
								sql<number>`COUNT(CASE WHEN ${folderFilter} THEN 1 END)`.mapWith(
									Number,
								),
							collectionTotal: count(),
						})
						.from(Db.videos)
						.leftJoin(
							Db.organizations,
							eq(Db.videos.orgId, Db.organizations.id),
						)
						.where(collectionWhereClause),
				),
			],
			{ concurrency: 2 },
		);
		return {
			locations,
			total: countRow?.total ?? 0,
			collectionTotal: countRow?.collectionTotal ?? 0,
		};
	}

	if (space.kind === "organization") {
		const folderFilter = folderId
			? eq(Db.sharedVideos.folderId, folderId)
			: isNull(Db.sharedVideos.folderId);
		const collectionWhereClause = and(
			eq(Db.sharedVideos.organizationId, user.activeOrganizationId),
			isNull(Db.organizations.tombstoneAt),
		);
		const whereClause = and(collectionWhereClause, folderFilter);
		const [locations, [countRow]] = yield* Effect.all(
			[
				database.use((db) =>
					db
						.select({
							id: Db.sharedVideos.videoId,
							folderId: Db.sharedVideos.folderId,
						})
						.from(Db.sharedVideos)
						.innerJoin(Db.videos, eq(Db.sharedVideos.videoId, Db.videos.id))
						.leftJoin(
							Db.organizations,
							eq(Db.videos.orgId, Db.organizations.id),
						)
						.where(whereClause)
						.orderBy(desc(Db.videos.effectiveCreatedAt))
						.limit(limit)
						.offset(offset),
				),
				database.use((db) =>
					db
						.select({
							total:
								sql<number>`COUNT(DISTINCT CASE WHEN ${folderFilter} THEN ${Db.sharedVideos.videoId} END)`.mapWith(
									Number,
								),
							collectionTotal:
								sql<number>`COUNT(DISTINCT ${Db.sharedVideos.videoId})`.mapWith(
									Number,
								),
						})
						.from(Db.sharedVideos)
						.innerJoin(Db.videos, eq(Db.sharedVideos.videoId, Db.videos.id))
						.leftJoin(
							Db.organizations,
							eq(Db.videos.orgId, Db.organizations.id),
						)
						.where(collectionWhereClause),
				),
			],
			{ concurrency: 2 },
		);
		return {
			locations,
			total: countRow?.total ?? 0,
			collectionTotal: countRow?.collectionTotal ?? 0,
		};
	}

	const folderFilter = folderId
		? eq(Db.spaceVideos.folderId, folderId)
		: isNull(Db.spaceVideos.folderId);
	const collectionWhereClause = and(
		eq(Db.spaceVideos.spaceId, space.id),
		isNull(Db.organizations.tombstoneAt),
	);
	const whereClause = and(collectionWhereClause, folderFilter);
	const [locations, [countRow]] = yield* Effect.all(
		[
			database.use((db) =>
				db
					.select({
						id: Db.spaceVideos.videoId,
						folderId: Db.spaceVideos.folderId,
					})
					.from(Db.spaceVideos)
					.innerJoin(Db.videos, eq(Db.spaceVideos.videoId, Db.videos.id))
					.leftJoin(Db.organizations, eq(Db.videos.orgId, Db.organizations.id))
					.where(whereClause)
					.orderBy(desc(Db.videos.effectiveCreatedAt))
					.limit(limit)
					.offset(offset),
			),
			database.use((db) =>
				db
					.select({
						total:
							sql<number>`COUNT(DISTINCT CASE WHEN ${folderFilter} THEN ${Db.spaceVideos.videoId} END)`.mapWith(
								Number,
							),
						collectionTotal:
							sql<number>`COUNT(DISTINCT ${Db.spaceVideos.videoId})`.mapWith(
								Number,
							),
					})
					.from(Db.spaceVideos)
					.innerJoin(Db.videos, eq(Db.spaceVideos.videoId, Db.videos.id))
					.leftJoin(Db.organizations, eq(Db.videos.orgId, Db.organizations.id))
					.where(collectionWhereClause),
			),
		],
		{ concurrency: 2 },
	);
	return {
		locations,
		total: countRow?.total ?? 0,
		collectionTotal: countRow?.collectionTotal ?? 0,
	};
});

const getCapRows = Effect.fn("Mobile.getCapRows")(function* (
	locations: ReadonlyArray<{
		id: Video.VideoId;
		folderId: Folder.FolderId | null;
	}>,
) {
	if (locations.length === 0) return [];

	const database = yield* Database;
	const folderIds = new Map(
		locations.map((location) => [location.id, location.folderId]),
	);
	const rows = yield* database.use((db) => {
		const inheritedPassword = db
			.select({ value: sql`1` })
			.from(Db.spaceVideos)
			.innerJoin(Db.spaces, eq(Db.spaces.id, Db.spaceVideos.spaceId))
			.where(
				and(
					eq(Db.spaceVideos.videoId, Db.videos.id),
					isNotNull(Db.spaces.password),
				),
			);

		return db
			.select({
				id: Db.videos.id,
				ownerId: Db.videos.ownerId,
				name: Db.videos.name,
				createdAt: Db.videos.createdAt,
				updatedAt: Db.videos.updatedAt,
				ownerName: Db.users.name,
				duration: Db.videos.duration,
				folderId: Db.videos.folderId,
				public: Db.videos.public,
				hasPassword: sql<boolean>`${Db.videos.password} IS NOT NULL`.mapWith(
					Boolean,
				),
				hasInheritedPassword: exists(inheritedPassword).mapWith(Boolean),
				commentCount: sql<number>`COUNT(DISTINCT CASE WHEN ${Db.comments.type} = 'text' THEN ${Db.comments.id} END)`,
				reactionCount: sql<number>`COUNT(DISTINCT CASE WHEN ${Db.comments.type} = 'emoji' THEN ${Db.comments.id} END)`,
				uploadVideoId: Db.videoUploads.videoId,
				uploadUploaded: Db.videoUploads.uploaded,
				uploadTotal: Db.videoUploads.total,
				uploadPhase: Db.videoUploads.phase,
				processingProgress: Db.videoUploads.processingProgress,
				processingMessage: Db.videoUploads.processingMessage,
				processingError: Db.videoUploads.processingError,
				metadata: Db.videos.metadata,
				transcriptionStatus: Db.videos.transcriptionStatus,
			})
			.from(Db.videos)
			.leftJoin(Db.comments, eq(Db.videos.id, Db.comments.videoId))
			.leftJoin(Db.users, eq(Db.videos.ownerId, Db.users.id))
			.leftJoin(Db.videoUploads, activeUploadJoin)
			.where(
				inArray(
					Db.videos.id,
					locations.map((location) => location.id),
				),
			)
			.groupBy(
				Db.videos.id,
				Db.videos.ownerId,
				Db.videos.name,
				Db.videos.createdAt,
				Db.videos.updatedAt,
				Db.users.name,
				Db.videos.duration,
				Db.videos.folderId,
				Db.videos.public,
				Db.videos.password,
				Db.videoUploads.videoId,
				Db.videoUploads.uploaded,
				Db.videoUploads.total,
				Db.videoUploads.phase,
				Db.videoUploads.processingProgress,
				Db.videoUploads.processingMessage,
				Db.videoUploads.processingError,
				Db.videos.metadata,
				Db.videos.transcriptionStatus,
			)
			.orderBy(desc(Db.videos.effectiveCreatedAt));
	});
	if (rows.length === 0) return [];
	const ownerIds = Array.from(new Set(rows.map((row) => row.ownerId)));
	const owners = yield* database.use((db) =>
		db
			.select({ id: Db.users.id, preferences: Db.users.preferences })
			.from(Db.users)
			.where(inArray(Db.users.id, ownerIds)),
	);
	const ownerPreferences = new Map(
		owners.map((owner) => [owner.id, owner.preferences]),
	);

	return rows.map((row) => ({
		...row,
		folderId: folderIds.get(row.id) ?? null,
		ownerPreferences: ownerPreferences.get(row.ownerId) ?? null,
	}));
});

const getCapsList = Effect.fn("Mobile.getCapsList")(function* (
	params: (typeof Mobile.MobileCapsListParams)["Type"],
	publicOrigin: string,
) {
	const page = parsePositiveInteger(params.page, 1, 10_000);
	const limit = parsePositiveInteger(params.limit, 20, 50);
	const folderId = params.folderId
		? Folder.FolderId.make(params.folderId)
		: null;
	const videos = yield* Videos;
	const user = yield* CurrentUser;
	const space = yield* getSelectedSpace(params.spaceId);

	const [{ locations, total, collectionTotal }, folders, blockedUserIds] =
		yield* Effect.all(
			[
				getCapLocations({ folderId, page, limit, space }),
				folderId
					? Effect.succeed([])
					: space
						? getSpaceRootFolders(space)
						: getRootFolders(user.activeOrganizationId),
				getCurrentBlockedUserIds(),
			],
			{ concurrency: 3 },
		);
	const rows = yield* getCapRows(locations);
	const visibleRows = rows.filter(
		(row) =>
			!blockedUserIds.includes(row.ownerId) &&
			!getBlockedUserIds(row.ownerPreferences).includes(user.id),
	);
	const ownedRows = visibleRows.filter((row) => row.ownerId === user.id);
	const analytics = yield* videos
		.getAnalyticsBulkForOwner(
			ownedRows.map((row) => row.id),
			user.id,
		)
		.pipe(Effect.catchAll(() => Effect.succeed([])));
	const viewCounts = new Map<Video.VideoId, number>();

	ownedRows.forEach((row, index) => {
		viewCounts.set(row.id, analytics[index]?.count ?? 0);
	});

	const caps = visibleRows.map((row) =>
		toMobileCapSummary(row, viewCounts.get(row.id) ?? 0, publicOrigin, user.id),
	);

	return {
		folders,
		caps,
		page,
		limit,
		total,
		collectionTotal,
		hasMore: page * limit < total,
	};
});

const getCapStatuses = Effect.fn("Mobile.getCapStatuses")(function* (
	rawIds: readonly Video.VideoId[],
) {
	const ids = Array.from(new Set(rawIds));
	if (ids.length === 0 || ids.length > 25) {
		return yield* Effect.fail(new HttpApiError.BadRequest());
	}

	const user = yield* CurrentUser;
	const database = yield* Database;
	const rows = yield* database.use((db) =>
		db
			.select({
				id: Db.videos.id,
				uploadVideoId: Db.videoUploads.videoId,
				uploaded: Db.videoUploads.uploaded,
				total: Db.videoUploads.total,
				phase: Db.videoUploads.phase,
				processingProgress: Db.videoUploads.processingProgress,
				processingMessage: Db.videoUploads.processingMessage,
				processingError: Db.videoUploads.processingError,
			})
			.from(Db.videos)
			.leftJoin(Db.videoUploads, activeUploadJoin)
			.where(and(eq(Db.videos.ownerId, user.id), inArray(Db.videos.id, ids))),
	);

	return {
		caps: rows.map((row) => ({
			id: row.id,
			upload:
				row.uploadVideoId && row.phase !== "complete"
					? {
							uploaded: Number(row.uploaded ?? 0),
							total: Number(row.total ?? 0),
							phase: row.phase ?? "uploading",
							processingProgress: Number(row.processingProgress ?? 0),
							processingMessage: row.processingMessage,
							processingError: row.processingError ? "Processing failed" : null,
						}
					: null,
		})),
	};
});

const createMobileFolder = Effect.fn("Mobile.createFolder")(function* (
	input: MobileFolderCreateInput,
) {
	const user = yield* CurrentUser;
	const name = input.name.trim();
	if (!name) return yield* Effect.fail(new HttpApiError.BadRequest());

	const organizationId = user.activeOrganizationId;
	yield* assertOrganizationAccess(organizationId);
	const space = yield* getSelectedSpace(input.spaceId);
	if (space && !space.canManage) {
		return yield* Effect.fail(new HttpApiError.Forbidden());
	}

	const color = input.color ?? "normal";
	const id = Folder.FolderId.make(nanoId());
	const database = yield* Database;

	yield* database.use((db) =>
		db.insert(Db.folders).values({
			id,
			name,
			color,
			organizationId,
			createdById: user.id,
			parentId: null,
			spaceId: space?.id ?? null,
		}),
	);

	yield* Effect.sync(() => {
		revalidatePath("/dashboard/caps");
		if (space) revalidatePath(`/dashboard/spaces/${space.id}`);
	});

	return {
		id,
		name,
		color,
		parentId: null,
		videoCount: 0,
	};
});

const resolveMobileVideoAccess = Effect.fn("Mobile.resolveVideoAccess")(
	function* (videoId: Video.VideoId) {
		const user = yield* CurrentUser;
		const blockedUserIds = yield* getCurrentBlockedUserIds();
		yield* assertOrganizationAccess(user.activeOrganizationId);
		const database = yield* Database;
		const [row] = yield* database.use((db) => {
			const inheritedPassword = db
				.select({ value: sql`1` })
				.from(Db.spaceVideos)
				.innerJoin(Db.spaces, eq(Db.spaces.id, Db.spaceVideos.spaceId))
				.where(
					and(
						eq(Db.spaceVideos.videoId, Db.videos.id),
						isNotNull(Db.spaces.password),
					),
				);
			const sharedWithOrganization = db
				.select({ value: sql`1` })
				.from(Db.sharedVideos)
				.where(
					and(
						eq(Db.sharedVideos.videoId, Db.videos.id),
						eq(Db.sharedVideos.organizationId, user.activeOrganizationId),
					),
				);
			const spaceMembership = db
				.select({ value: sql`1` })
				.from(Db.spaceMembers)
				.where(
					and(
						eq(Db.spaceMembers.spaceId, Db.spaces.id),
						eq(Db.spaceMembers.userId, user.id),
					),
				);
			const sharedWithAccessibleSpace = db
				.select({ value: sql`1` })
				.from(Db.spaceVideos)
				.innerJoin(Db.spaces, eq(Db.spaces.id, Db.spaceVideos.spaceId))
				.where(
					and(
						eq(Db.spaceVideos.videoId, Db.videos.id),
						eq(Db.spaces.organizationId, user.activeOrganizationId),
						or(
							eq(Db.spaces.createdById, user.id),
							eq(Db.spaces.privacy, "Public"),
							exists(spaceMembership),
						),
					),
				);

			return db
				.select({
					ownerId: Db.videos.ownerId,
					ownerPreferences: Db.users.preferences,
					linkExpiresAt: Db.videos.linkExpiresAt,
					linkExpiryAction: Db.videos.linkExpiryAction,
					linkExpiredAt: Db.videos.linkExpiredAt,
					hasPassword: sql<boolean>`${Db.videos.password} IS NOT NULL`.mapWith(
						Boolean,
					),
					hasInheritedPassword: exists(inheritedPassword).mapWith(Boolean),
					sharedWithOrganization: exists(sharedWithOrganization).mapWith(
						Boolean,
					),
					sharedWithAccessibleSpace: exists(sharedWithAccessibleSpace).mapWith(
						Boolean,
					),
				})
				.from(Db.videos)
				.leftJoin(Db.users, eq(Db.videos.ownerId, Db.users.id))
				.where(eq(Db.videos.id, videoId))
				.limit(1);
		});

		if (!row) return yield* Effect.fail(new HttpApiError.NotFound());
		if (
			blockedUserIds.includes(row.ownerId) ||
			getBlockedUserIds(row.ownerPreferences).includes(user.id)
		) {
			return yield* Effect.fail(new HttpApiError.NotFound());
		}
		if (row.ownerId === user.id) {
			return { row, status: "granted" as MobileVideoAccessStatus };
		}
		if (
			row.linkExpiresAt instanceof Date &&
			row.linkExpiryAction === "delete" &&
			row.linkExpiresAt.getTime() <= Date.now()
		) {
			return { row, status: "restricted" as MobileVideoAccessStatus };
		}
		if (
			(row.sharedWithOrganization || row.sharedWithAccessibleSpace) &&
			!row.hasPassword &&
			!row.hasInheritedPassword
		) {
			return { row, status: "granted" as MobileVideoAccessStatus };
		}

		// Everything else follows the share page's rules: public links, org and
		// space shares in any of the viewer's orgs, viewer grants, email-domain
		// restrictions and passwords unlocked through /caps/:id/unlock.
		const policy = yield* VideosPolicy;
		const status = yield* policy.canView(videoId).pipe(
			Effect.as("granted" as MobileVideoAccessStatus),
			Effect.catchTags({
				PolicyDenied: () =>
					Effect.succeed("restricted" as MobileVideoAccessStatus),
				VerifyVideoPasswordError: () =>
					Effect.succeed("password_required" as MobileVideoAccessStatus),
			}),
		);
		return { row, status };
	},
);

const assertMobileVideoAccess = Effect.fn("Mobile.assertVideoAccess")(
	function* (videoId: Video.VideoId) {
		const { row, status } = yield* resolveMobileVideoAccess(videoId);
		if (status !== "granted") {
			return yield* Effect.fail(new HttpApiError.Forbidden());
		}
		return row;
	},
);

const MOBILE_VIDEO_ACCESS_HEADER = "x-cap-video-access";
const MOBILE_VIDEO_ACCESS_TTL_MS = 12 * 60 * 60 * 1000;
const MOBILE_VIDEO_ACCESS_MAX_TOKEN_LENGTH = 4096;

type MobileVideoAccessToken = {
	videoId: string;
	userId: string;
	hashes: string[];
	expiresAt: number;
};

const readMobileVideoAccessHashes = (
	request: HttpServerRequest.HttpServerRequest,
	videoId: Video.VideoId,
	userId: User.UserId,
) =>
	Effect.promise(async (): Promise<string[]> => {
		const token = request.headers[MOBILE_VIDEO_ACCESS_HEADER];
		if (
			typeof token !== "string" ||
			token.length === 0 ||
			token.length > MOBILE_VIDEO_ACCESS_MAX_TOKEN_LENGTH
		) {
			return [];
		}
		try {
			const parsed = JSON.parse(
				await decrypt(token),
			) as Partial<MobileVideoAccessToken>;
			if (
				parsed.videoId !== videoId ||
				parsed.userId !== userId ||
				typeof parsed.expiresAt !== "number" ||
				parsed.expiresAt < Date.now() ||
				!Array.isArray(parsed.hashes)
			) {
				return [];
			}
			return parsed.hashes
				.filter((hash): hash is string => typeof hash === "string")
				.slice(0, 10);
		} catch {
			return [];
		}
	});

/**
 * Mobile requests carry no cookies, so a password unlocked in the app travels
 * as an encrypted, user- and video-bound token instead of the share page's
 * x-cap-password cookie.
 */
const withMobileVideoAccess =
	(request: HttpServerRequest.HttpServerRequest, videoId: Video.VideoId) =>
	<A, E, R>(effect: Effect.Effect<A, E, R>) =>
		Effect.gen(function* () {
			const user = yield* CurrentUser;
			const passwords = yield* readMobileVideoAccessHashes(
				request,
				videoId,
				user.id,
			);
			if (passwords.length === 0) return yield* effect;
			return yield* Effect.provideService(
				effect,
				Video.VideoPasswordAttachment,
				{ passwords },
			);
		});

const unlockMobileCap = Effect.fn("Mobile.unlockCap")(function* (
	videoId: Video.VideoId,
	password: string,
	request: HttpServerRequest.HttpServerRequest,
) {
	const user = yield* CurrentUser;
	if (password.length === 0 || password.length > 512) {
		return yield* Effect.fail(new HttpApiError.BadRequest());
	}
	const limited = yield* Effect.promise(() =>
		isRateLimited(RATE_LIMIT_IDS.MOBILE_VIDEO_PASSWORD, {
			key: `mobile-video-password:${user.id}`,
			headers: toHeaders(request.headers),
		}),
	);
	if (limited) return yield* Effect.fail(new HttpApiError.BadRequest());

	// Blocked owners and missing videos are 404 before any password check.
	yield* resolveMobileVideoAccess(videoId);

	const database = yield* Database;
	const [video] = yield* database.use((db) =>
		db
			.select({ password: Db.videos.password })
			.from(Db.videos)
			.where(eq(Db.videos.id, videoId))
			.limit(1),
	);
	if (!video) return yield* Effect.fail(new HttpApiError.NotFound());
	const spacePasswords = yield* database.use((db) =>
		db
			.select({ password: Db.spaces.password })
			.from(Db.spaceVideos)
			.innerJoin(Db.spaces, eq(Db.spaceVideos.spaceId, Db.spaces.id))
			.where(eq(Db.spaceVideos.videoId, videoId)),
	);
	const candidates = collectPasswordHashes({
		videoPassword: video.password,
		spacePasswords,
	});

	let verifiedHash: string | null = null;
	for (const hash of candidates) {
		const valid = yield* Effect.promise(() =>
			verifyPlainPassword(hash, password).catch(() => false),
		);
		if (valid) {
			verifiedHash = hash;
			break;
		}
	}
	if (!verifiedHash) return yield* Effect.fail(new HttpApiError.Forbidden());

	const { status } = yield* Effect.provideService(
		resolveMobileVideoAccess(videoId),
		Video.VideoPasswordAttachment,
		{ passwords: [verifiedHash] },
	);
	if (status !== "granted") {
		return yield* Effect.fail(new HttpApiError.Forbidden());
	}

	const expiresAt = Date.now() + MOBILE_VIDEO_ACCESS_TTL_MS;
	const token: MobileVideoAccessToken = {
		videoId,
		userId: user.id,
		hashes: [verifiedHash],
		expiresAt,
	};
	const accessToken = yield* Effect.tryPromise({
		try: () => encrypt(JSON.stringify(token)),
		catch: () => new HttpApiError.InternalServerError(),
	});
	return { accessToken, expiresAt: new Date(expiresAt).toISOString() };
});

const assertMobileVideoOwner = Effect.fn("Mobile.assertVideoOwner")(function* (
	videoId: Video.VideoId,
) {
	const user = yield* CurrentUser;
	const video = yield* assertMobileVideoAccess(videoId);
	if (video.ownerId !== user.id) {
		return yield* Effect.fail(new HttpApiError.NotFound());
	}
	return video;
});

const MOBILE_EDIT_BUSY_UPLOAD_PHASES = new Set([
	"uploading",
	"processing",
	"generating_thumbnail",
	"complete",
	"error",
]);

// Ownership is checked before viewing rules, so another person's private or password-protected video is a 404.
const assertMobileVideoEditor = Effect.fn("Mobile.assertVideoEditor")(
	function* (videoId: Video.VideoId) {
		const user = yield* CurrentUser;
		const database = yield* Database;
		const [owned] = yield* database.use((db) =>
			db
				.select({ ownerId: Db.videos.ownerId })
				.from(Db.videos)
				.where(eq(Db.videos.id, videoId))
				.limit(1),
		);
		if (!owned || owned.ownerId !== user.id) {
			return yield* Effect.fail(new HttpApiError.NotFound());
		}
		yield* assertMobileVideoOwner(videoId);
	},
);

const getCapEdit = Effect.fn("Mobile.getCapEdit")(function* (
	videoId: Video.VideoId,
) {
	yield* assertMobileVideoEditor(videoId);
	const database = yield* Database;
	const [row] = yield* database.use((db) =>
		db
			.select({
				duration: Db.videos.duration,
				source: Db.videos.source,
				isScreenshot: Db.videos.isScreenshot,
				metadata: Db.videos.metadata,
				uploadPhase: Db.videoUploads.phase,
			})
			.from(Db.videos)
			.leftJoin(Db.videoUploads, eq(Db.videos.id, Db.videoUploads.videoId))
			.where(eq(Db.videos.id, videoId))
			.limit(1),
	);
	if (!row) return yield* Effect.fail(new HttpApiError.NotFound());
	const [edit] = yield* database.use((db) =>
		db
			.select({ editSpec: Db.videoEdits.editSpec })
			.from(Db.videoEdits)
			.where(eq(Db.videoEdits.videoId, videoId))
			.limit(1),
	);

	const duration = row.duration ?? 0;
	const editable =
		!row.isScreenshot &&
		(row.source.type === "desktopMP4" || row.source.type === "webMP4") &&
		duration > 0;
	const isPro = yield* currentUserIsPro();
	const busy =
		Boolean(row.metadata?.editProcessing) ||
		(row.uploadPhase !== null &&
			MOBILE_EDIT_BUSY_UPLOAD_PHASES.has(row.uploadPhase));
	const status = !editable
		? ("not_editable" as const)
		: !isPro
			? ("pro_required" as const)
			: busy
				? ("busy" as const)
				: ("available" as const);
	const hasEdits = edit
		? !areEditSpecsEquivalent(
				edit.editSpec,
				createIdentityEditSpec(edit.editSpec.sourceDuration),
			)
		: false;
	return { status, duration, hasEdits };
});

const runMobileVideoEdit = Effect.fn("Mobile.runVideoEdit")(function* (
	videoId: Video.VideoId,
	run: (user: typeof Db.users.$inferSelect) => Promise<unknown>,
) {
	yield* assertMobileVideoEditor(videoId);
	const user = yield* CurrentUser;
	const database = yield* Database;
	const [userRow] = yield* database.use((db) =>
		db.select().from(Db.users).where(eq(Db.users.id, user.id)).limit(1),
	);
	if (!userRow) return yield* Effect.fail(new HttpApiError.Forbidden());
	yield* Effect.tryPromise({
		try: () => run(userRow),
		catch: (error) => {
			if (!(error instanceof VideoEditError)) {
				return new HttpApiError.InternalServerError();
			}
			switch (error.code) {
				case "rate_limited":
					return new Mobile.MobileTooManyRequests();
				case "not_found":
					return new HttpApiError.NotFound();
				case "busy":
					return new HttpApiError.Conflict();
				case "invalid":
				case "not_editable":
				case "unavailable":
					return new HttpApiError.BadRequest();
				default:
					return new HttpApiError.Forbidden();
			}
		},
	});
	return { success: true as const };
});

const getLinkAccessState = Effect.fn("Mobile.getLinkAccessState")(function* (
	videoId: Video.VideoId,
) {
	const database = yield* Database;
	const [state] = yield* database.use((db) =>
		db
			.select({
				videoSettings: Db.videos.settings,
				organizationSettings: Db.organizations.settings,
				allowedEmailDomain: Db.organizations.allowedEmailDomain,
			})
			.from(Db.videos)
			.innerJoin(Db.organizations, eq(Db.videos.orgId, Db.organizations.id))
			.where(eq(Db.videos.id, videoId))
			.limit(1),
	);
	return state;
});

const getCapById = Effect.fn("Mobile.getCapById")(function* (
	videoId: Video.VideoId,
	publicOrigin: string,
) {
	const user = yield* CurrentUser;
	const access = yield* assertMobileVideoAccess(videoId);
	const database = yield* Database;

	const [row] = yield* database.use((db) =>
		db
			.select({
				id: Db.videos.id,
				ownerId: Db.videos.ownerId,
				name: Db.videos.name,
				createdAt: Db.videos.createdAt,
				updatedAt: Db.videos.updatedAt,
				ownerName: Db.users.name,
				duration: Db.videos.duration,
				folderId: Db.videos.folderId,
				public: Db.videos.public,
				hasPassword: sql<boolean>`${Db.videos.password} IS NOT NULL`.mapWith(
					Boolean,
				),
				commentCount: sql<number>`COUNT(DISTINCT CASE WHEN ${Db.comments.type} = 'text' THEN ${Db.comments.id} END)`,
				reactionCount: sql<number>`COUNT(DISTINCT CASE WHEN ${Db.comments.type} = 'emoji' THEN ${Db.comments.id} END)`,
				uploadVideoId: Db.videoUploads.videoId,
				uploadUploaded: Db.videoUploads.uploaded,
				uploadTotal: Db.videoUploads.total,
				uploadPhase: Db.videoUploads.phase,
				processingProgress: Db.videoUploads.processingProgress,
				processingMessage: Db.videoUploads.processingMessage,
				processingError: Db.videoUploads.processingError,
				metadata: Db.videos.metadata,
				transcriptionStatus: Db.videos.transcriptionStatus,
			})
			.from(Db.videos)
			.leftJoin(Db.comments, eq(Db.videos.id, Db.comments.videoId))
			.leftJoin(Db.users, eq(Db.videos.ownerId, Db.users.id))
			.leftJoin(Db.videoUploads, activeUploadJoin)
			.where(eq(Db.videos.id, videoId))
			.groupBy(
				Db.videos.id,
				Db.videos.ownerId,
				Db.videos.name,
				Db.videos.createdAt,
				Db.videos.updatedAt,
				Db.users.name,
				Db.videos.duration,
				Db.videos.folderId,
				Db.videos.public,
				Db.videos.password,
				Db.videoUploads.videoId,
				Db.videoUploads.uploaded,
				Db.videoUploads.total,
				Db.videoUploads.phase,
				Db.videoUploads.processingProgress,
				Db.videoUploads.processingMessage,
				Db.videoUploads.processingError,
				Db.videos.metadata,
				Db.videos.transcriptionStatus,
			),
	);

	if (!row) return yield* Effect.fail(new HttpApiError.NotFound());
	const capRow: CapRow = {
		...row,
		hasInheritedPassword: access.hasInheritedPassword,
		ownerPreferences: access.ownerPreferences,
	};

	const analytics = yield* Effect.flatMap(Videos, (videos) =>
		videos.getAnalytics(capRow.id),
	).pipe(
		Effect.map((result) => result.count),
		Effect.catchAll(() => Effect.succeed(0)),
	);

	const linkAccessState =
		capRow.ownerId === user.id && capRow.public
			? yield* getLinkAccessState(capRow.id)
			: undefined;
	const linkAccess = linkAccessState
		? describeLinkAccessChoice({ isPublic: capRow.public, ...linkAccessState })
		: undefined;
	const linkRestricted = linkAccessState
		? isLinkRestricted({ isPublic: capRow.public, ...linkAccessState })
		: undefined;

	return {
		row: capRow,
		cap: {
			...toMobileCapSummary(capRow, analytics, publicOrigin, user.id, true),
			...(linkAccess ? { linkAccess } : {}),
			...(linkRestricted === undefined ? {} : { linkRestricted }),
		},
	};
});

const assertCanCreateFeedback = Effect.fn("Mobile.assertCanCreateFeedback")(
	function* (videoId: Video.VideoId) {
		yield* assertMobileVideoAccess(videoId);
	},
);

const getComments = Effect.fn("Mobile.getComments")(function* (
	videoId: Video.VideoId,
	commentId?: Comment.CommentId,
) {
	const user = yield* CurrentUser;
	const database = yield* Database;
	const imageUploads = yield* ImageUploads;
	const blockedUserIds = yield* getCurrentBlockedUserIds();

	const rows = yield* database.use((db) =>
		db
			.select({
				id: Db.comments.id,
				videoId: Db.comments.videoId,
				type: Db.comments.type,
				content: Db.comments.content,
				timestamp: Db.comments.timestamp,
				parentCommentId: Db.comments.parentCommentId,
				createdAt: Db.comments.createdAt,
				updatedAt: Db.comments.updatedAt,
				authorId: Db.comments.authorId,
				authorName: Db.users.name,
				authorImage: Db.users.image,
				authorPreferences: Db.users.preferences,
			})
			.from(Db.comments)
			.leftJoin(Db.users, eq(Db.comments.authorId, Db.users.id))
			.where(
				and(
					// MobileComment's response schema only decodes text/emoji; a media
					// comment row here would ParseError the whole response.
					inArray(Db.comments.type, ["text", "emoji"]),
					commentId
						? and(
								eq(Db.comments.videoId, videoId),
								eq(Db.comments.id, commentId),
							)
						: eq(Db.comments.videoId, videoId),
				),
			)
			.orderBy(Db.comments.createdAt),
	);
	const visibleRows = rows.filter(
		(row) =>
			!blockedUserIds.includes(row.authorId) &&
			!getBlockedUserIds(row.authorPreferences).includes(user.id),
	);

	const authorImages = Array.from(
		new Set(
			visibleRows.flatMap((row) => (row.authorImage ? [row.authorImage] : [])),
		),
	);
	const imageUrls = yield* Effect.forEach(
		authorImages,
		(image) =>
			imageUploads
				.resolveImageUrl(image)
				.pipe(Effect.catchAll(() => Effect.succeed(null))),
		{ concurrency: 5 },
	);
	const imageUrlByKey = new Map(
		authorImages.map((image, index) => [image, imageUrls[index] ?? null]),
	);

	return visibleRows.map((row) => ({
		id: row.id,
		videoId: row.videoId,
		// Safe: the query filters to these two types (media comments are hidden
		// from the mobile API until its schema learns about them).
		type: row.type as "text" | "emoji",
		content: row.content,
		timestamp: row.timestamp,
		parentCommentId: row.parentCommentId,
		createdAt: toIsoString(row.createdAt),
		updatedAt: toIsoString(row.updatedAt),
		author: {
			id: row.authorId,
			name: row.authorName,
			imageUrl: row.authorImage
				? (imageUrlByKey.get(row.authorImage) ?? null)
				: null,
		},
	}));
});

const getMobileVideoRules = Effect.fn("Mobile.getVideoRules")(function* (
	videoId: Video.VideoId,
) {
	const database = yield* Database;
	const [[video], sharedSpaces] = yield* Effect.all(
		[
			database.use((db) =>
				db
					.select({
						ownerId: Db.videos.ownerId,
						orgId: Db.videos.orgId,
						metadata: Db.videos.metadata,
						createdAt: Db.videos.createdAt,
						settings: Db.videos.settings,
						orgSettings: Db.organizations.settings,
						isScreenshot: Db.videos.isScreenshot,
						source: Db.videos.source,
						ownerImage: Db.users.image,
						ownerStripeSubscriptionStatus: Db.users.stripeSubscriptionStatus,
						ownerThirdPartyStripeSubscriptionId:
							Db.users.thirdPartyStripeSubscriptionId,
					})
					.from(Db.videos)
					.leftJoin(Db.organizations, eq(Db.organizations.id, Db.videos.orgId))
					.leftJoin(Db.users, eq(Db.users.id, Db.videos.ownerId))
					.where(eq(Db.videos.id, videoId))
					.limit(1),
			),
			database.use((db) =>
				db
					.select({
						id: Db.spaces.id,
						name: Db.spaces.name,
						organizationId: Db.spaces.organizationId,
						settings: Db.spaces.settings,
						hasPassword:
							sql<boolean>`${Db.spaces.password} IS NOT NULL`.mapWith(Boolean),
					})
					.from(Db.spaceVideos)
					.innerJoin(Db.spaces, eq(Db.spaceVideos.spaceId, Db.spaces.id))
					.where(eq(Db.spaceVideos.videoId, videoId)),
			),
		],
		{ concurrency: "unbounded" },
	);
	if (!video) return yield* Effect.fail(new HttpApiError.NotFound());

	const rules = resolveEffectiveVideoRules({
		videoSettings: video.settings,
		organizationSettings: video.orgSettings,
		spaces: sharedSpaces.filter((space) => space.id !== space.organizationId),
	});
	return {
		settings: rules.settings,
		defaultPlaybackSpeed: resolveDefaultPlaybackSpeed(
			video.settings?.defaultPlaybackSpeed,
			video.orgSettings?.defaultPlaybackSpeed,
		),
		isScreenshot: video.isScreenshot,
		isSegmentsSource: video.source?.type === "desktopSegments",
		ownerId: video.ownerId,
		orgId: video.orgId,
		metadata: video.metadata,
		ownerImage: video.ownerImage,
		createdAt: video.createdAt,
		ownerBilling: {
			stripeSubscriptionStatus: video.ownerStripeSubscriptionStatus,
			thirdPartyStripeSubscriptionId: video.ownerThirdPartyStripeSubscriptionId,
		},
	};
});

// Fail-open like the share page: a broken check never blocks playback.
const isMobileVideoOverShareLimit = (
	videoId: Video.VideoId,
	rules: MobileVideoRules,
) =>
	userIsPro(rules.ownerBilling)
		? Effect.succeed(false)
		: Effect.promise(async () => {
				const overShareLimit = await isVideoOverShareableLinkLimit({
					id: videoId,
					ownerId: rules.ownerId,
					createdAt: rules.createdAt,
					isScreenshot: rules.isScreenshot,
				}).catch(() => false);
				if (overShareLimit || !rules.orgId) return overShareLimit;
				return isVideoOverFreePlanDuration({
					id: videoId,
					ownerId: rules.ownerId,
					orgId: rules.orgId,
					metadata: rules.metadata,
				}).catch(() => false);
			});

type MobileVideoRules = Effect.Effect.Success<
	ReturnType<typeof getMobileVideoRules>
>;

const getMobileCapViewer = Effect.fn("Mobile.getCapViewer")(function* (
	row: CapRow,
	rules: MobileVideoRules,
) {
	const user = yield* CurrentUser;
	const imageUploads = yield* ImageUploads;
	const hasActiveUpload = Boolean(
		row.uploadVideoId && row.uploadPhase !== "complete",
	);
	const [canDownload, ownerImageUrl, overShareLimit] = yield* Effect.all(
		[
			hasActiveUpload || rules.isSegmentsSource
				? Effect.succeed(false)
				: Effect.promise(() =>
						canUserDownloadVideo({
							userId: user.id,
							ownerId: row.ownerId,
							videoId: row.id,
						}).catch(() => false),
					),
			rules.ownerImage
				? imageUploads
						.resolveImageUrl(rules.ownerImage)
						.pipe(Effect.catchAll(() => Effect.succeed(null)))
				: Effect.succeed(null),
			isMobileVideoOverShareLimit(row.id, rules),
		],
		{ concurrency: "unbounded" },
	);
	return {
		settings: rules.settings,
		defaultPlaybackSpeed: rules.defaultPlaybackSpeed,
		canDownload,
		isScreenshot: rules.isScreenshot,
		overShareLimit,
		ownerImageUrl,
		aiGenerationStatus: getMetadataString(
			getMetadataRecord(row.metadata),
			"aiGenerationStatus",
		),
	};
});

const getCapDetail = Effect.fn("Mobile.getCapDetail")(function* (
	videoId: Video.VideoId,
	publicOrigin: string,
) {
	const { row, cap } = yield* getCapById(videoId, publicOrigin);
	const metadata = getMetadataRecord(row.metadata);
	const [comments, rules] = yield* Effect.all(
		[getComments(videoId), getMobileVideoRules(videoId)],
		{ concurrency: "unbounded" },
	);
	const viewer = yield* getMobileCapViewer(row, rules);
	const { settings } = rules;

	return {
		cap,
		summary: settings.disableSummary
			? null
			: getMetadataString(metadata, "summary"),
		chapters: settings.disableChapters ? [] : getMetadataChapters(metadata),
		transcriptionStatus: row.transcriptionStatus,
		comments: comments.filter((comment) =>
			comment.type === "emoji"
				? !settings.disableReactions
				: !settings.disableComments,
		),
		shareUrl: `${publicOrigin}/s/${videoId}`,
		viewer,
	};
});

const reportMobileCap = Effect.fn("Mobile.reportCap")(function* (
	videoId: Video.VideoId,
	reason: (typeof Mobile.MobileContentReportInput)["Type"]["reason"],
	publicOrigin: string,
) {
	const user = yield* CurrentUser;
	const { row } = yield* getCapById(videoId, publicOrigin);
	yield* Effect.tryPromise({
		try: () =>
			createMobileContentReport({
				reporter: {
					id: user.id,
					email: user.email,
				},
				content: {
					id: row.id,
					ownerId: row.ownerId,
					title: row.name,
				},
				reason,
			}),
		catch: () => new HttpApiError.InternalServerError(),
	});
	return { success: true as const };
});

const createMobileComment = Effect.fn("Mobile.createComment")(function* ({
	videoId,
	content,
	timestamp,
	parentCommentId: requestedParentCommentId,
	type,
}: {
	videoId: Video.VideoId;
	content: string;
	timestamp: number | null;
	parentCommentId: Comment.CommentId | null;
	type: "text" | "emoji";
}) {
	const user = yield* CurrentUser;
	if (yield* Effect.promise(() => isCommentRateLimited(user.id))) {
		return yield* Effect.fail(new HttpApiError.BadRequest());
	}
	let parentCommentId = requestedParentCommentId;
	yield* assertCanCreateFeedback(videoId);
	const { settings } = yield* getMobileVideoRules(videoId);
	if (type === "emoji" ? settings.disableReactions : settings.disableComments) {
		return yield* Effect.fail(new HttpApiError.Forbidden());
	}

	const trimmedContent = content.trim();
	if (trimmedContent.length === 0) {
		return yield* Effect.fail(new HttpApiError.BadRequest());
	}

	const id = Comment.CommentId.make(nanoId());
	const now = new Date();
	const database = yield* Database;
	if (parentCommentId) {
		const requestedParentId = parentCommentId;
		const [parent] = yield* database.use((db) =>
			db
				.select({
					id: Db.comments.id,
					parentCommentId: Db.comments.parentCommentId,
				})
				.from(Db.comments)
				.where(
					and(
						eq(Db.comments.id, requestedParentId),
						eq(Db.comments.videoId, videoId),
						eq(Db.comments.type, "text"),
					),
				)
				.limit(1),
		);
		if (!parent) return yield* Effect.fail(new HttpApiError.NotFound());
		// Threads are one level deep, like the share page: a reply to a reply
		// joins the top-level comment's thread.
		if (parent.parentCommentId) {
			parentCommentId = parent.parentCommentId;
		}
	}
	yield* database.use((db) =>
		db.insert(Db.comments).values({
			id,
			authorId: user.id,
			type,
			content: trimmedContent,
			videoId,
			timestamp,
			parentCommentId,
			createdAt: now,
			updatedAt: now,
		}),
	);

	const notificationType = parentCommentId
		? "reply"
		: type === "emoji"
			? "reaction"
			: "comment";

	yield* Effect.tryPromise(() =>
		createNotification({
			type: notificationType,
			videoId,
			authorId: user.id,
			comment: { id, content: trimmedContent },
			parentCommentId: parentCommentId ?? undefined,
		}),
	).pipe(Effect.catchAll(() => Effect.void));

	const comments = yield* getComments(videoId, id);
	const created = comments.find((comment) => comment.id === id);
	if (!created)
		return yield* Effect.fail(new HttpApiError.InternalServerError());
	return created;
});

const MOBILE_VIEW_TRACKING_DELAY_MS = 2 * 60 * 1000;
const MOBILE_FIRST_VIEW_EMAIL_CUTOFF = new Date("2026-03-04T00:00:00Z");

const readHeader = (
	request: HttpServerRequest.HttpServerRequest,
	name: string,
) => {
	const value = request.headers[name]?.trim();
	if (!value || value === "unknown") return "";
	try {
		return decodeURIComponent(value).slice(0, 256);
	} catch {
		return value.slice(0, 256);
	}
};

/** Mirrors the share page's view tracking for signed-in viewers watching in the app. */
const trackMobileCapView = Effect.fn("Mobile.trackCapView")(function* (
	videoId: Video.VideoId,
	sessionId: string,
	request: HttpServerRequest.HttpServerRequest,
) {
	const user = yield* CurrentUser;
	const trimmedSession = sessionId.trim().slice(0, 128);
	if (!/^[A-Za-z0-9_-]{8,128}$/.test(trimmedSession)) {
		return yield* Effect.fail(new HttpApiError.BadRequest());
	}
	yield* assertMobileVideoAccess(videoId);

	const database = yield* Database;
	const [video] = yield* database.use((db) =>
		db
			.select({
				orgId: Db.videos.orgId,
				ownerId: Db.videos.ownerId,
				createdAt: Db.videos.createdAt,
				updatedAt: Db.videos.updatedAt,
				firstViewEmailSentAt: Db.videos.firstViewEmailSentAt,
				activeUploadVideoId: Db.videoUploads.videoId,
			})
			.from(Db.videos)
			.leftJoin(Db.videoUploads, activeUploadJoin)
			.where(eq(Db.videos.id, videoId))
			.limit(1),
	);
	if (!video) return yield* Effect.fail(new HttpApiError.NotFound());
	if (
		video.ownerId === user.id ||
		video.activeUploadVideoId ||
		Date.now() - video.updatedAt.getTime() < MOBILE_VIEW_TRACKING_DELAY_MS
	) {
		return { success: true as const };
	}

	const tinybird = yield* Tinybird;
	yield* tinybird
		.appendEvents([
			{
				timestamp: new Date().toISOString(),
				session_id: trimmedSession,
				action: "page_hit",
				version: "1.0",
				tenant_id: video.orgId || video.ownerId,
				video_id: videoId,
				pathname: `/s/${videoId}`,
				country: readHeader(request, "x-vercel-ip-country"),
				region: readHeader(request, "x-vercel-ip-country-region"),
				city: readHeader(request, "x-vercel-ip-city"),
				browser: "Cap for iOS",
				device: "mobile",
				os: "iOS",
				user_id: user.id,
			},
		])
		.pipe(Effect.catchAll(() => Effect.void));

	yield* Effect.forkDaemon(
		Effect.tryPromise(() =>
			createNotification({ type: "view", videoId, authorId: user.id }),
		).pipe(Effect.catchAll(() => Effect.void)),
	);

	if (
		video.createdAt >= MOBILE_FIRST_VIEW_EMAIL_CUTOFF &&
		!video.firstViewEmailSentAt
	) {
		yield* Effect.forkDaemon(
			Effect.tryPromise(() =>
				sendFirstViewEmail({
					videoId,
					viewerUserId: user.id,
					isAnonymous: false,
				}),
			).pipe(Effect.catchAll(() => Effect.void)),
		);
	}
	return { success: true as const };
});

const getPlayback = Effect.fn("Mobile.getPlayback")(function* (
	videoId: Video.VideoId,
	publicOrigin: string,
) {
	yield* assertMobileVideoAccess(videoId);
	const rules = yield* getMobileVideoRules(videoId);
	// The share page doesn't mount a player for videos over the free link
	// quota; mobile refuses the source instead of hiding it.
	if (yield* isMobileVideoOverShareLimit(videoId, rules)) {
		return yield* Effect.fail(new HttpApiError.Forbidden());
	}
	const repo = yield* VideosRepo;
	const storage = yield* Storage;
	const maybeVideo = yield* repo.getById(videoId);
	if (Option.isNone(maybeVideo)) {
		return yield* Effect.fail(new HttpApiError.NotFound());
	}
	const [video] = maybeVideo.value;
	const viewer = yield* CurrentUser;
	const viewerIsOwner = viewer.id === video.ownerId;
	const linkExpiresAt = unwrapOptionalValue(video.linkExpiresAt);
	const linkExpiryAction = unwrapOptionalValue(video.linkExpiryAction);
	let viewerHasMemberAccess = false;
	if (
		!viewerIsOwner &&
		linkExpiresAt !== null &&
		linkExpiryAction !== "delete"
	) {
		const videosPolicy = yield* VideosPolicy;
		viewerHasMemberAccess = yield* videosPolicy.hasExplicitMemberAccess(video);
	}
	const expiryContext = {
		linkExpiresAt,
		linkExpiryAction,
		viewerIsOwner,
		viewerHasMemberAccess,
	};
	const transcriptValidity = capValidityToLinkExpiry(
		{ expiresIn: DEFAULT_SIGNED_URL_EXPIRES_SECONDS },
		expiryContext,
	);
	const playbackValidity = capValidityToLinkExpiry(
		playbackUrlValidity(),
		expiryContext,
	);
	if (!playbackValidity) {
		return yield* Effect.fail(new HttpApiError.Forbidden());
	}

	const [bucket] = yield* storage.getAccessForVideo(video);
	const source = Video.Video.getSource(video);

	const transcriptKey = `${video.ownerId}/${video.id}/transcription.vtt`;
	const transcriptAllowed =
		(!rules.settings.disableTranscript || !rules.settings.disableCaptions) &&
		transcriptValidity !== null;
	const transcriptUrl = transcriptAllowed
		? yield* bucket.headObject(transcriptKey).pipe(
				Effect.flatMap(() =>
					bucket.getSignedObjectUrl(transcriptKey, transcriptValidity),
				),
				Effect.map((url) =>
					resolveMobileWebResourceUrl(url, serverEnv().WEB_URL, publicOrigin),
				),
				Effect.catchAll(() => Effect.succeed(null)),
			)
		: null;

	if (source instanceof Video.Mp4Source) {
		if (
			!viewerIsOwner &&
			(yield* Effect.promise(() =>
				firstViewDecision(
					{
						id: video.id,
						createdAt: video.createdAt,
						metadata: Option.getOrNull(video.metadata),
					},
					source.getFileKey(),
				),
			)) !== "play"
		)
			return yield* Effect.fail(new HttpApiError.Forbidden());
		const signedUrl = yield* bucket.getSignedObjectUrl(
			source.getFileKey(),
			playbackValidity,
		);
		const url = resolveMobileWebResourceUrl(
			signedUrl,
			serverEnv().WEB_URL,
			publicOrigin,
		);
		return { kind: "mp4" as const, url, transcriptUrl };
	}

	if (source instanceof Video.M3U8Source) {
		const signedUrl = yield* bucket.getSignedObjectUrl(
			source.getPlaylistFileKey(),
			playbackValidity,
		);
		const url = resolveMobileWebResourceUrl(
			signedUrl,
			serverEnv().WEB_URL,
			publicOrigin,
		);
		return { kind: "hls" as const, url, transcriptUrl };
	}

	if (source instanceof Video.SegmentsSource) {
		return {
			kind: "hls" as const,
			url: `${publicOrigin}/api/playlist?videoId=${video.id}&videoType=segments-master`,
			transcriptUrl,
		};
	}

	return yield* Effect.fail(new HttpApiError.NotFound());
});

const currentUserIsPro = Effect.fn("Mobile.currentUserIsPro")(function* () {
	const user = yield* CurrentUser;
	const database = yield* Database;
	const [userRow] = yield* database.use((db) =>
		db
			.select({
				stripeSubscriptionStatus: Db.users.stripeSubscriptionStatus,
				thirdPartyStripeSubscriptionId: Db.users.thirdPartyStripeSubscriptionId,
			})
			.from(Db.users)
			.where(eq(Db.users.id, user.id))
			.limit(1),
	);
	return userIsPro(userRow);
});

const toMobileAnalyticsData = (
	data: Awaited<ReturnType<typeof getOrgAnalyticsData>>,
	fallbackName: string,
) => {
	const chartLimit = 96;
	const chartGroupSize = Math.ceil(data.chart.length / chartLimit);
	const chart =
		chartGroupSize <= 1
			? data.chart
			: Array.from(
					{ length: Math.ceil(data.chart.length / chartGroupSize) },
					(_, groupIndex) => {
						const group = data.chart.slice(
							groupIndex * chartGroupSize,
							(groupIndex + 1) * chartGroupSize,
						);
						return {
							bucket: group.at(-1)?.bucket ?? "",
							caps: group.reduce((total, point) => total + point.caps, 0),
							views: group.reduce((total, point) => total + point.views, 0),
							comments: group.reduce(
								(total, point) => total + point.comments,
								0,
							),
							reactions: group.reduce(
								(total, point) => total + point.reactions,
								0,
							),
						};
					},
				);
	return {
		...data,
		capName: data.capName ?? fallbackName,
		chart,
		breakdowns: {
			...data.breakdowns,
			topCaps: data.breakdowns.topCaps.map((cap) => ({
				...cap,
				id: Video.VideoId.make(cap.id),
			})),
		},
	};
};

const getCapAnalytics = Effect.fn("Mobile.getCapAnalytics")(function* (
	videoId: Video.VideoId,
	range: (typeof Mobile.MobileAnalyticsRange)["Type"],
) {
	const user = yield* CurrentUser;
	const database = yield* Database;
	const [video] = yield* database.use((db) =>
		db
			.select({ name: Db.videos.name, orgId: Db.videos.orgId })
			.from(Db.videos)
			.where(and(eq(Db.videos.id, videoId), eq(Db.videos.ownerId, user.id)))
			.limit(1),
	);
	if (!video) return yield* Effect.fail(new HttpApiError.NotFound());

	if (!(yield* currentUserIsPro())) {
		return { available: false as const, data: null };
	}

	const data = yield* Effect.tryPromise({
		try: () => getOrgAnalyticsData(video.orgId, range, undefined, videoId),
		catch: () => new HttpApiError.InternalServerError(),
	});
	return {
		available: true as const,
		data: toMobileAnalyticsData(data, video.name),
	};
});

const getOrganizationAnalytics = Effect.fn("Mobile.getOrganizationAnalytics")(
	function* (
		range: (typeof Mobile.MobileAnalyticsRange)["Type"],
		spaceId: string | undefined,
	) {
		const user = yield* CurrentUser;
		const organizationId = user.activeOrganizationId;
		yield* assertOrganizationAccess(organizationId);

		if (spaceId) {
			const canView = yield* Effect.tryPromise({
				try: () => canViewSpaceAnalytics(user.id, organizationId, spaceId),
				catch: () => new HttpApiError.InternalServerError(),
			});
			if (!canView) return yield* Effect.fail(new HttpApiError.Forbidden());
		}

		if (!(yield* currentUserIsPro())) {
			return { available: false as const, data: null };
		}

		const data = yield* Effect.tryPromise({
			try: () => getOrgAnalyticsData(organizationId, range, spaceId),
			catch: () => new HttpApiError.InternalServerError(),
		});
		return {
			available: true as const,
			data: toMobileAnalyticsData(data, ""),
		};
	},
);

const isLoomUrl = (value: string) => {
	try {
		const url = new URL(value);
		return (
			url.protocol === "https:" &&
			(url.hostname === "loom.com" || url.hostname.endsWith(".loom.com"))
		);
	} catch {
		return false;
	}
};

const toHeaders = (headers: Record<string, string>) => {
	const result = new Headers();
	for (const [key, value] of Object.entries(headers)) result.set(key, value);
	return result;
};

// Signed-in sessions only, and limited per user: these are forwarded with the
// server's analytics secret, so an open endpoint would let anyone write
// made-up events into it. The user comes from the session, never the payload.
const trackMobileEvents = Effect.fn("Mobile.trackEvents")(function* (
	input: MobileEventsInput,
	request: HttpServerRequest.HttpServerRequest,
) {
	const user = yield* CurrentUser;
	const headers = toHeaders(request.headers);
	const limited = yield* Effect.promise(() =>
		isRateLimited(RATE_LIMIT_IDS.MOBILE_EVENTS, {
			key: `mobile-events:${user.id}`,
			headers,
		}),
	);
	if (limited) return yield* Effect.fail(new Mobile.MobileTooManyRequests());
	if (!acceptsClientEvents()) return { success: true as const };

	const events = prepareMobileEvents(input, Date.now());
	if (events.length === 0) return { success: true as const };

	const result = yield* Effect.promise(() =>
		sendClientEvents({
			profileId: user.id,
			userAgent: mobileUserAgent(input.app),
			ip: clientAddress(headers),
			events,
		}),
	);
	if (result && result.sent === 0) {
		return yield* Effect.fail(new HttpApiError.InternalServerError());
	}
	return { success: true as const };
});

const importLoom = Effect.fn("Mobile.importLoom")(function* (
	loomUrlInput: string,
	request: HttpServerRequest.HttpServerRequest,
) {
	const loomUrl = loomUrlInput.trim();
	if (!isLoomUrl(loomUrl)) {
		return yield* Effect.fail(new HttpApiError.BadRequest());
	}

	const user = yield* CurrentUser;
	const database = yield* Database;
	const [userRow] = yield* database.use((db) =>
		db.select().from(Db.users).where(eq(Db.users.id, user.id)).limit(1),
	);
	if (!userRow) return yield* Effect.fail(new HttpApiError.Forbidden());
	if (!userIsPro(userRow)) {
		return yield* Effect.fail(new HttpApiError.Forbidden());
	}
	yield* assertOrganizationAccess(user.activeOrganizationId);

	const limited = yield* Effect.promise(() =>
		isRateLimited(RATE_LIMIT_IDS.AGENT_LOOM_IMPORT, {
			key: `loom-import:${user.id}`,
			headers: toHeaders(request.headers),
		}),
	);
	if (limited) return yield* Effect.fail(new HttpApiError.BadRequest());

	const result = yield* Effect.tryPromise({
		try: () =>
			importLoomVideoForOwner({
				loomUrl,
				orgId: user.activeOrganizationId,
				ownerId: user.id,
			}),
		catch: () => new HttpApiError.InternalServerError(),
	});
	if (!result.success || !result.videoId) {
		return yield* Effect.fail(
			result.errorCode
				? new HttpApiError.InternalServerError()
				: new HttpApiError.BadRequest(),
		);
	}
	return {
		id: result.videoId,
		shareUrl: `${getMobilePublicOrigin(request)}/s/${result.videoId}`,
	};
});

const createUpload = Effect.fn("Mobile.createUpload")(function* (
	input: MobileUploadCreateInput,
	publicOrigin: string,
) {
	const user = yield* CurrentUser;
	const organizationId = input.organizationId ?? user.activeOrganizationId;
	yield* assertOrganizationAccess(organizationId);

	const screenshotExtension = getScreenshotExtension(input.contentType);
	if (!input.contentType.startsWith("video/") && !screenshotExtension) {
		return yield* Effect.fail(new HttpApiError.BadRequest());
	}
	if (
		screenshotExtension &&
		(input.contentLength === undefined ||
			input.contentLength <= 0 ||
			input.contentLength > MOBILE_SCREENSHOT_MAX_BYTES)
	) {
		return yield* Effect.fail(new HttpApiError.BadRequest());
	}

	const database = yield* Database;
	const storage = yield* Storage;
	const repo = yield* VideosRepo;
	const folderId = input.folderId;

	if (folderId) {
		const [folder] = yield* database.use((db) =>
			db
				.select({ id: Db.folders.id })
				.from(Db.folders)
				.where(
					and(
						eq(Db.folders.id, folderId),
						eq(Db.folders.organizationId, organizationId),
						eq(Db.folders.createdById, user.id),
						isNull(Db.folders.spaceId),
					),
				),
		);
		if (!folder) return yield* Effect.fail(new HttpApiError.NotFound());
	}

	const writable = yield* storage.getWritableAccessForUser(
		user.id,
		organizationId,
	);

	if (screenshotExtension) {
		// Same shape as the web image import: no upload-progress row and no processing,
		// so the Cap shows its image as soon as the file lands.
		const screenshotId = Video.VideoId.make(nanoId());
		const isPublic = yield* Effect.tryPromise(() =>
			getNewVideoPublic(organizationId),
		);
		yield* database.use((db) =>
			db.insert(Db.videos).values({
				id: screenshotId,
				name: getUploadTitle(input.fileName),
				ownerId: user.id,
				orgId: organizationId,
				source: { type: "webMP4" },
				isScreenshot: true,
				bucket: Option.getOrNull(writable.bucketId),
				storageIntegrationId: Option.getOrNull(writable.storageIntegrationId),
				public: isPublic,
				...(folderId ? { folderId } : {}),
			}),
		);
		const screenshotKey = `${user.id}/${screenshotId}/screenshot/screen-capture.${screenshotExtension}`;
		const screenshotContentType =
			screenshotExtension === "png" ? "image/png" : "image/jpeg";
		const screenshotUpload = yield* writable.access.createUploadTarget(
			screenshotKey,
			{
				contentType: screenshotContentType,
				method: "put",
				fields: {
					"Content-Type": screenshotContentType,
					"x-amz-meta-userid": user.id,
					"x-amz-meta-source": "cap-mobile-ios",
				},
			},
		);
		return {
			id: screenshotId,
			shareUrl: `${publicOrigin}/s/${screenshotId}`,
			rawFileKey: screenshotKey,
			upload: screenshotUpload,
		};
	}

	const videoId = yield* repo.create(
		{
			ownerId: user.id,
			orgId: organizationId,
			name: getUploadTitle(input.fileName),
			public: yield* Effect.tryPromise(() => getNewVideoPublic(organizationId)),
			source: { type: "webMP4" },
			bucketId: writable.bucketId,
			storageIntegrationId: writable.storageIntegrationId,
			folderId: Option.fromNullable(folderId),
			width: Option.fromNullable(input.width),
			height: Option.fromNullable(input.height),
			duration: Option.fromNullable(input.durationSeconds),
			metadata: Option.none(),
			transcriptionStatus: Option.none(),
		},
		{
			initialUpload: {
				total: input.contentLength ?? 0,
				mode: "singlepart",
			},
		},
	);
	const rawFileKey = `${user.id}/${videoId}/raw-upload.${getFileExtension(input)}`;
	const storedContentType = toStoredUploadContentType(input.contentType);
	const upload = yield* writable.access.createUploadTarget(rawFileKey, {
		contentType: storedContentType,
		method: "put",
		fields: {
			"Content-Type": storedContentType,
			"x-amz-meta-userid": user.id,
			"x-amz-meta-source": "cap-mobile-ios",
		},
	});
	return {
		id: videoId,
		shareUrl: `${publicOrigin}/s/${videoId}`,
		rawFileKey,
		upload,
	};
});

const mobileRecordingSegmentPattern =
	/^segments\/(?:video|audio)\/(?:init\.mp4|segment_[0-9]{3,6}\.m4s)$/;

const createRecording = Effect.fn("Mobile.createRecording")(function* (
	input: MobileRecordingCreateInput,
	publicOrigin: string,
) {
	const user = yield* CurrentUser;
	const organizationId = input.organizationId ?? user.activeOrganizationId;
	yield* assertOrganizationAccess(organizationId);

	if (
		input.fileName.trim().length === 0 ||
		input.fileName.length > 255 ||
		!Number.isInteger(input.width) ||
		input.width < 1 ||
		input.width > 7680 ||
		!Number.isInteger(input.height) ||
		input.height < 1 ||
		input.height > 7680 ||
		!Number.isInteger(input.fps) ||
		input.fps < 1 ||
		input.fps > 120
	) {
		return yield* Effect.fail(new HttpApiError.BadRequest());
	}

	const database = yield* Database;
	const storage = yield* Storage;
	const repo = yield* VideosRepo;
	const folderId = input.folderId;

	if (folderId) {
		const [folder] = yield* database.use((db) =>
			db
				.select({ id: Db.folders.id })
				.from(Db.folders)
				.where(
					and(
						eq(Db.folders.id, folderId),
						eq(Db.folders.organizationId, organizationId),
						eq(Db.folders.createdById, user.id),
						isNull(Db.folders.spaceId),
					),
				),
		);
		if (!folder) return yield* Effect.fail(new HttpApiError.NotFound());
	}

	const writable = yield* storage.getWritableAccessForUser(
		user.id,
		organizationId,
	);
	const videoId = yield* repo.create(
		{
			ownerId: user.id,
			orgId: organizationId,
			name: getUploadTitle(input.fileName),
			public: yield* Effect.tryPromise(() => getNewVideoPublic(organizationId)),
			source: { type: "desktopSegments" },
			bucketId: writable.bucketId,
			storageIntegrationId: writable.storageIntegrationId,
			folderId: Option.fromNullable(folderId),
			width: Option.some(input.width),
			height: Option.some(input.height),
			duration: Option.none(),
			metadata: Option.some({ source: "mobileCamera", fps: input.fps }),
			transcriptionStatus: Option.none(),
		},
		{
			initialUpload: {
				total: 0,
				mode: "singlepart",
			},
		},
	);

	return {
		id: videoId,
		shareUrl: `${publicOrigin}/s/${videoId}`,
	};
});

const getOwnedRecording = Effect.fn("Mobile.getOwnedRecording")(function* (
	videoId: Video.VideoId,
) {
	const user = yield* CurrentUser;
	const repo = yield* VideosRepo;
	const maybeVideo = yield* repo.getById(videoId);
	if (Option.isNone(maybeVideo)) {
		return yield* Effect.fail(new HttpApiError.NotFound());
	}
	const [video] = maybeVideo.value;
	if (video.ownerId !== user.id) {
		return yield* Effect.fail(new HttpApiError.NotFound());
	}
	return video;
});

const createRecordingUploadTargets = Effect.fn(
	"Mobile.createRecordingUploadTargets",
)(function* (videoId: Video.VideoId, rawSubpaths: readonly string[]) {
	const subpaths = Array.from(new Set(rawSubpaths));
	if (
		subpaths.length === 0 ||
		subpaths.length > 25 ||
		subpaths.some((subpath) => !mobileRecordingSegmentPattern.test(subpath))
	) {
		return yield* Effect.fail(new HttpApiError.BadRequest());
	}

	const video = yield* getOwnedRecording(videoId);
	if (video.source.type !== "desktopSegments") {
		return yield* Effect.fail(new HttpApiError.BadRequest());
	}

	const storage = yield* Storage;
	const [bucket] = yield* storage.getAccessForVideo(video);
	const entries = yield* Effect.all(
		subpaths.map((subpath) =>
			bucket
				.createUploadTarget(`${video.ownerId}/${video.id}/${subpath}`, {
					contentType: "video/mp4",
					method: "put",
				})
				.pipe(Effect.map((upload) => [subpath, upload] as const)),
		),
		{ concurrency: 6 },
	);

	return { uploads: Object.fromEntries(entries) };
});

const completeRecording = Effect.fn("Mobile.completeRecording")(function* (
	videoId: Video.VideoId,
	input: MobileRecordingCompleteInput,
) {
	const user = yield* CurrentUser;
	const video = yield* getOwnedRecording(videoId);
	if (video.source.type === "desktopMP4") {
		return { success: true as const };
	}
	if (video.source.type !== "desktopSegments") {
		return yield* Effect.fail(new HttpApiError.BadRequest());
	}

	const videoSegments = [...input.videoSegments].sort(
		(a, b) => a.index - b.index,
	);
	const audioSegments = [...input.audioSegments].sort(
		(a, b) => a.index - b.index,
	);
	const validTrack = (segments: typeof videoSegments, required: boolean) =>
		(!required || segments.length > 0) &&
		segments.length <= 18_000 &&
		segments.every(
			(segment, position) =>
				Number.isInteger(segment.index) &&
				segment.index === position + 1 &&
				Number.isFinite(segment.duration) &&
				segment.duration > 0 &&
				segment.duration <= 10,
		);
	if (
		!validTrack(videoSegments, true) ||
		!validTrack(audioSegments, false) ||
		!Number.isFinite(input.durationSeconds) ||
		input.durationSeconds <= 0 ||
		input.durationSeconds > 43_200 ||
		!Number.isSafeInteger(input.totalBytes) ||
		input.totalBytes < 0 ||
		input.totalBytes > 2_000_000_000_000
	) {
		return yield* Effect.fail(new HttpApiError.BadRequest());
	}

	const database = yield* Database;
	const [userRow] = yield* database.use((db) =>
		db
			.select({
				stripeSubscriptionStatus: Db.users.stripeSubscriptionStatus,
				thirdPartyStripeSubscriptionId: Db.users.thirdPartyStripeSubscriptionId,
			})
			.from(Db.users)
			.where(eq(Db.users.id, user.id))
			.limit(1),
	);
	if (
		!Mobile.isMobileRecordingDurationAllowed({
			durationSeconds: Mobile.mobileRecordingGateDurationSeconds({
				durationSeconds: input.durationSeconds,
				videoSegments,
			}),
			isPro: userIsPro(userRow),
		})
	) {
		return yield* Effect.fail(new HttpApiError.Forbidden());
	}

	const storage = yield* Storage;
	const [bucket] = yield* storage.getAccessForVideo(video);
	const source = new Video.SegmentsSource({
		videoId: video.id,
		ownerId: video.ownerId,
	});
	const manifest = JSON.stringify({
		version: 2,
		video_init_uploaded: true,
		audio_init_uploaded: audioSegments.length > 0,
		video_segments: videoSegments,
		audio_segments: audioSegments,
		is_complete: true,
	});

	yield* bucket.putObject(source.getManifestKey(), manifest, {
		contentType: "application/json",
		contentLength: Buffer.byteLength(manifest),
	});
	yield* database.use(async (db) => {
		await db
			.update(Db.videos)
			.set({ duration: input.durationSeconds })
			.where(and(eq(Db.videos.id, video.id), eq(Db.videos.ownerId, user.id)));
		await db
			.update(Db.videoUploads)
			.set({
				uploaded: Math.trunc(input.totalBytes),
				total: Math.trunc(input.totalBytes),
				updatedAt: new Date(),
			})
			.where(eq(Db.videoUploads.videoId, video.id));
	});

	yield* Effect.tryPromise({
		try: () =>
			queueDesktopSegmentsFinalization({ videoId: video.id, userId: user.id }),
		catch: () => new HttpApiError.InternalServerError(),
	});

	yield* Effect.sync(() => {
		revalidatePath("/dashboard/caps");
		revalidatePath(`/s/${video.id}`);
	});
	return { success: true as const };
});

const ApiLive = HttpApiBuilder.api(Mobile.MobileApiContract).pipe(
	Layer.provide(
		HttpApiBuilder.group(Mobile.MobileApiContract, "mobile", (handlers) =>
			Effect.gen(function* () {
				const videos = yield* Videos;
				const database = yield* Database;

				return handlers
					.handle("getAuthConfig", () =>
						Effect.succeed({
							appleAuthAvailable: Boolean(
								serverEnv().APPLE_CLIENT_ID && serverEnv().APPLE_CLIENT_SECRET,
							),
							googleAuthAvailable: Boolean(serverEnv().GOOGLE_CLIENT_ID),
							workosAuthAvailable: Boolean(
								serverEnv().WORKOS_CLIENT_ID && serverEnv().WORKOS_API_KEY,
							),
						}),
					)
					.handle("requestSession", ({ request, urlParams }) =>
						withMappedErrors(
							Effect.gen(function* () {
								if (
									yield* Effect.promise(() =>
										shouldRefuseTorExit(
											"mobile-session",
											toHeaders(request.headers),
										),
									)
								) {
									const blockedUrl = new URL("/login", getDeploymentOrigin());
									blockedUrl.searchParams.set("error", "SignupBlocked");
									return HttpServerResponse.redirect(blockedUrl.toString());
								}
								const user = yield* getCurrentUser;
								if (Option.isNone(user) || urlParams.provider === "workos") {
									const loginRedirectUrl =
										Mobile.createMobileSessionLoginRedirectUrl({
											deploymentOrigin: getDeploymentOrigin(),
											requestUrl: request.url,
											provider: urlParams.provider,
											organizationId: urlParams.organizationId,
										});
									return HttpServerResponse.redirect(
										loginRedirectUrl.toString(),
									);
								}

								const session = yield* createMobileApiKey(user.value.id);

								if (urlParams.redirectUri) {
									const redirectUrl = getMobileRedirectUrl(
										urlParams.redirectUri,
									);
									if (!redirectUrl) {
										return yield* Effect.fail(new HttpApiError.BadRequest());
									}

									redirectUrl.searchParams.set("api_key", session.apiKey);
									redirectUrl.searchParams.set("user_id", user.value.id);
									return HttpServerResponse.redirect(redirectUrl.toString());
								}

								return session;
							}),
						),
					)
					.handle("requestEmailSession", ({ payload, request }) =>
						withMappedErrors(
							requestEmailSession(payload.email, toHeaders(request.headers)),
						),
					)
					.handle("verifyEmailSession", ({ payload, request }) =>
						withMappedErrors(
							verifyEmailSession(payload, toHeaders(request.headers)),
						),
					)
					.handle("revokeSession", ({ headers }) =>
						withMappedErrors(
							Effect.gen(function* () {
								const token = parseBearerToken(headers.authorization);
								if (!token)
									return yield* Effect.fail(new HttpApiError.Unauthorized());
								yield* database.use(async (db) => {
									await db
										.delete(Db.authApiKeys)
										.where(authApiKeyRowFor(token));
									// Delivery already skips tokens whose session is gone; this only tidies up,
									// so it must never stop the key above from being revoked.
									await db
										.delete(Db.mobilePushTokens)
										.where(
											eq(
												Db.mobilePushTokens.sessionHash,
												pushSessionHash(token),
											),
										)
										.catch(() => undefined);
								});
								return { success: true as const };
							}),
						),
					)
					.handle("requestAccountDeletion", () =>
						withMappedErrors(requestAccountDeletion()),
					)
					.handle("blockUser", ({ payload }) =>
						withMappedErrors(blockMobileUser(payload.userId)),
					)
					.handle("getNotificationPreferences", () =>
						withMappedErrors(getNotificationPreferences()),
					)
					.handle("updateNotificationPreferences", ({ payload }) =>
						withMappedErrors(updateNotificationPreferences(payload)),
					)
					.handle("registerPushToken", ({ payload, headers }) =>
						withMappedErrors(registerPushToken(payload, headers.authorization)),
					)
					.handle("removePushToken", ({ payload }) =>
						withMappedErrors(removePushToken(payload.token)),
					)
					.handle("trackEvents", ({ payload, request }) =>
						trackMobileEvents(payload, request),
					)
					.handle("bootstrap", () => withMappedErrors(getBootstrap()))
					.handle("setActiveOrganization", ({ payload }) =>
						withMappedErrors(
							Effect.gen(function* () {
								const user = yield* CurrentUser;
								yield* assertOrganizationAccess(payload.organizationId);
								yield* database.use((db) =>
									db
										.update(Db.users)
										.set({ activeOrganizationId: payload.organizationId })
										.where(eq(Db.users.id, user.id)),
								);
								return yield* getBootstrap();
							}),
						),
					)
					.handle("updateProfile", ({ payload }) =>
						withMappedErrors(updateProfile(payload)),
					)
					.handle("updateProfileImage", ({ payload }) =>
						withMappedErrors(updateProfileImage(payload)),
					)
					.handle("removeProfileImage", () =>
						withMappedErrors(updateProfileImage(null)),
					)
					.handle("listCaps", ({ request, urlParams }) =>
						withMappedErrors(
							getCapsList(urlParams, getMobilePublicOrigin(request)),
						),
					)
					.handle("getCapStatuses", ({ payload }) =>
						withMappedErrors(getCapStatuses(payload.ids)),
					)
					.handle("createFolder", ({ payload }) =>
						withMappedErrors(createMobileFolder(payload)),
					)
					.handle("getCap", ({ path, request }) =>
						withMappedErrors(
							getCapDetail(path.id, getMobilePublicOrigin(request)),
						).pipe(withMobileVideoAccess(request, path.id)),
					)
					.handle("getCapAccess", ({ path, request }) =>
						withMappedErrors(
							resolveMobileVideoAccess(path.id).pipe(
								Effect.map(({ status }) => ({ status })),
							),
						).pipe(withMobileVideoAccess(request, path.id)),
					)
					.handle("unlockCap", ({ path, payload, request }) =>
						withMappedErrors(
							unlockMobileCap(path.id, payload.password, request),
						),
					)
					.handle("trackCapView", ({ path, payload, request }) =>
						withMappedErrors(
							trackMobileCapView(path.id, payload.sessionId, request),
						).pipe(withMobileVideoAccess(request, path.id)),
					)
					.handle("reportCap", ({ path, payload, request }) =>
						withMappedErrors(
							reportMobileCap(
								path.id,
								payload.reason,
								getMobilePublicOrigin(request),
							),
						).pipe(withMobileVideoAccess(request, path.id)),
					)
					.handle("getCapThumbnail", ({ path, request }) =>
						withMappedErrors(
							Effect.gen(function* () {
								yield* assertMobileVideoAccess(path.id);
								const thumbnailUrl = yield* getMobileThumbnailUrl(path.id);
								if (!thumbnailUrl) {
									return yield* Effect.fail(new HttpApiError.NotFound());
								}
								return HttpServerResponse.redirect(thumbnailUrl).pipe(
									HttpServerResponse.setHeaders({
										"Cache-Control": "private, max-age=300",
									}),
								);
							}),
						).pipe(withMobileVideoAccess(request, path.id)),
					)
					.handle("updateCapSharing", ({ path, payload, request }) =>
						withMappedErrors(
							Effect.gen(function* () {
								const publicOrigin = getMobilePublicOrigin(request);
								const user = yield* CurrentUser;
								const owned = yield* assertMobileVideoOwner(path.id);
								const now = new Date();
								if (
									owned.linkExpiresAt instanceof Date &&
									owned.linkExpiryAction === "delete" &&
									owned.linkExpiresAt.getTime() <= now.getTime()
								) {
									return yield* Effect.fail(new HttpApiError.Conflict());
								}
								if (payload.linkAccess === "anyone") {
									const state = yield* getLinkAccessState(path.id);
									if (
										state?.organizationSettings?.allowPublicLinkOverride !==
										true
									) {
										return yield* Effect.fail(new HttpApiError.Forbidden());
									}
								}
								const nextLinkAccess = resolveLinkAccessWrite(
									payload.public,
									payload.linkAccess,
								);
								const expiryPatch =
									payload.public === true
										? {
												linkExpiredAt: null,
												linkExpiresAt: sql<Date | null>`CASE WHEN ${Db.videos.linkExpiresAt} IS NOT NULL AND ${Db.videos.linkExpiresAt} <= ${now} AND (${Db.videos.linkExpiryAction} IS NULL OR ${Db.videos.linkExpiryAction} <> 'delete') THEN NULL ELSE ${Db.videos.linkExpiresAt} END`,
												linkExpiryAction: sql<Video.LinkExpiryAction | null>`CASE WHEN ${Db.videos.linkExpiresAt} IS NULL OR (${Db.videos.linkExpiresAt} <= ${now} AND (${Db.videos.linkExpiryAction} IS NULL OR ${Db.videos.linkExpiryAction} <> 'delete')) THEN NULL ELSE ${Db.videos.linkExpiryAction} END`,
											}
										: {
												linkExpiresAt: sql<Date | null>`CASE WHEN ${Db.videos.linkExpiryAction} = 'private' THEN NULL ELSE ${Db.videos.linkExpiresAt} END`,
												linkExpiryAction: sql<Video.LinkExpiryAction | null>`CASE WHEN ${Db.videos.linkExpiryAction} = 'private' THEN NULL ELSE ${Db.videos.linkExpiryAction} END`,
											};
								yield* database.use((db) =>
									db
										.update(Db.videos)
										.set({
											public: payload.public,
											...(nextLinkAccess === undefined
												? {}
												: {
														settings: linkAccessSettingsPatch(nextLinkAccess),
													}),
											...expiryPatch,
										})
										.where(
											and(
												eq(Db.videos.id, path.id),
												eq(Db.videos.ownerId, user.id),
												payload.linkAccess === undefined
													? undefined
													: eq(Db.videos.public, true),
												or(
													isNull(Db.videos.linkExpiresAt),
													ne(Db.videos.linkExpiryAction, "delete"),
													sql`${Db.videos.linkExpiresAt} > ${now}`,
												),
											),
										),
								);
								const { cap } = yield* getCapById(path.id, publicOrigin);
								if (
									payload.linkAccess !== undefined &&
									payload.public &&
									!cap.public
								) {
									return yield* Effect.fail(new HttpApiError.Conflict());
								}
								return cap;
							}),
						),
					)
					.handle("updateCapTitle", ({ path, payload, request }) =>
						withMappedErrors(
							Effect.gen(function* () {
								const publicOrigin = getMobilePublicOrigin(request);
								const user = yield* CurrentUser;
								yield* assertMobileVideoOwner(path.id);
								const title = payload.title.trim();
								if (!title) {
									return yield* Effect.fail(new HttpApiError.BadRequest());
								}

								yield* database.use((db) =>
									db
										.update(Db.videos)
										.set({
											name: title,
											metadata: sql`JSON_SET(COALESCE(${Db.videos.metadata}, JSON_OBJECT()), '$.titleManuallyEdited', true)`,
										})
										.where(
											and(
												eq(Db.videos.id, path.id),
												eq(Db.videos.ownerId, user.id),
											),
										),
								);
								yield* Effect.promise(() =>
									enqueueVideoStorageNameSync(path.id),
								);
								yield* Effect.sync(() => {
									revalidatePath("/dashboard/caps");
									revalidatePath("/dashboard/shared-caps");
									revalidatePath(`/s/${path.id}`);
								});
								const { cap } = yield* getCapById(path.id, publicOrigin);
								return cap;
							}),
						),
					)
					.handle("updateCapPassword", ({ path, payload, request }) =>
						withMappedErrors(
							Effect.gen(function* () {
								const publicOrigin = getMobilePublicOrigin(request);
								const user = yield* CurrentUser;
								yield* assertMobileVideoOwner(path.id);
								const trimmedPassword = payload.password?.trim() ?? null;
								const nextPassword = trimmedPassword
									? yield* Effect.tryPromise({
											try: () => hashPassword(trimmedPassword),
											catch: () => new HttpApiError.InternalServerError(),
										})
									: null;

								yield* database.use((db) =>
									db
										.update(Db.videos)
										.set({ password: nextPassword })
										.where(
											and(
												eq(Db.videos.id, path.id),
												eq(Db.videos.ownerId, user.id),
											),
										),
								);
								yield* Effect.sync(() => {
									revalidatePath("/dashboard/caps");
									revalidatePath("/dashboard/shared-caps");
									revalidatePath(`/s/${path.id}`);
								});
								const { cap } = yield* getCapById(path.id, publicOrigin);
								return cap;
							}),
						),
					)
					.handle("deleteCap", ({ path }) =>
						withMappedErrors(
							videos
								.delete(path.id)
								.pipe(Effect.map(() => ({ success: true as const }))),
						),
					)
					.handle("getCapEdit", ({ path, request }) =>
						withMappedErrors(getCapEdit(path.id)).pipe(
							withMobileVideoAccess(request, path.id),
						),
					)
					.handle("saveCapEdit", ({ path, payload }) =>
						withMappedErrors(
							runMobileVideoEdit(path.id, (user) =>
								saveVideoEditsAsUser(user, path.id, {
									version: 1,
									sourceDuration: payload.sourceDuration,
									keepRanges: payload.keepRanges.map((range) => ({
										start: range.start,
										end: range.end,
									})),
								}),
							),
						),
					)
					.handle("restoreCapEdit", ({ path }) =>
						withMappedErrors(
							runMobileVideoEdit(path.id, (user) =>
								restoreVideoToOriginalAsUser(user, path.id),
							),
						),
					)
					.handle("getPlayback", ({ path, request }) =>
						withMappedErrors(
							getPlayback(path.id, getMobilePublicOrigin(request)),
						).pipe(withMobileVideoAccess(request, path.id)),
					)
					.handle("getDownload", ({ path, request }) =>
						withMappedErrors(
							Effect.gen(function* () {
								const publicOrigin = getMobilePublicOrigin(request);
								const user = yield* CurrentUser;
								const repo = yield* VideosRepo;
								const maybeVideo = yield* repo.getById(path.id);
								if (Option.isNone(maybeVideo)) {
									return yield* Effect.fail(new HttpApiError.NotFound());
								}
								const [video] = maybeVideo.value;
								yield* assertMobileVideoAccess(path.id);
								const canDownload = yield* Effect.tryPromise({
									try: () =>
										canUserDownloadVideo({
											userId: user.id,
											ownerId: video.ownerId,
											videoId: path.id,
										}),
									catch: () => new HttpApiError.InternalServerError(),
								});
								if (!canDownload) {
									return yield* Effect.fail(new HttpApiError.Forbidden());
								}

								return yield* videos.getDownloadInfo(path.id).pipe(
									Effect.flatMap(
										Option.match({
											onNone: () => Effect.fail(new HttpApiError.NotFound()),
											onSome: (info) =>
												Effect.succeed({
													fileName: info.fileName,
													url: resolveMobileWebResourceUrl(
														info.downloadUrl,
														serverEnv().WEB_URL,
														publicOrigin,
													),
												}),
										}),
									),
								);
							}),
						).pipe(withMobileVideoAccess(request, path.id)),
					)
					.handle("getCapAnalytics", ({ path, urlParams }) =>
						withMappedErrors(getCapAnalytics(path.id, urlParams.range ?? "7d")),
					)
					.handle("getOrganizationAnalytics", ({ urlParams }) =>
						withMappedErrors(
							getOrganizationAnalytics(
								urlParams.range ?? "7d",
								urlParams.spaceId,
							),
						),
					)
					.handle("getOrganizationSettings", () =>
						withMappedErrors(getOrganizationSettings()),
					)
					.handle("updateOrganizationSettings", ({ payload }) =>
						withMappedErrors(updateOrganizationSettings(payload)),
					)
					.handle("updateOrganizationIcon", ({ payload }) =>
						withMappedErrors(updateOrganizationIcon(payload)),
					)
					.handle("removeOrganizationIcon", () =>
						withMappedErrors(updateOrganizationIcon(null)),
					)
					.handle("importLoom", ({ payload, request }) =>
						withMappedErrors(importLoom(payload.loomUrl, request)),
					)
					.handle("createComment", ({ path, payload, request }) =>
						withMappedErrors(
							createMobileComment({
								videoId: path.id,
								content: payload.content,
								timestamp: payload.timestamp,
								parentCommentId: payload.parentCommentId ?? null,
								type: "text",
							}),
						).pipe(withMobileVideoAccess(request, path.id)),
					)
					.handle("deleteComment", ({ path }) =>
						withMappedErrors(
							Effect.gen(function* () {
								const user = yield* CurrentUser;
								const deleted = yield* database.use((db) =>
									db.transaction(async (tx) => {
										const [comment] = await tx
											.select({
												id: Db.comments.id,
												parentCommentId: Db.comments.parentCommentId,
											})
											.from(Db.comments)
											.where(
												and(
													eq(Db.comments.id, path.id),
													eq(Db.comments.authorId, user.id),
													inArray(Db.comments.type, ["text", "emoji"]),
												),
											)
											.limit(1);
										if (!comment) return false;
										await tx
											.delete(Db.comments)
											.where(
												and(
													eq(Db.comments.id, path.id),
													eq(Db.comments.authorId, user.id),
												),
											);
										if (comment.parentCommentId) {
											await tx
												.delete(Db.notifications)
												.where(
													and(
														eq(Db.notifications.type, "reply"),
														sql`JSON_EXTRACT(${Db.notifications.data}, '$.comment.id') = ${path.id}`,
													),
												);
										} else {
											await tx
												.delete(Db.notifications)
												.where(
													and(
														inArray(Db.notifications.type, [
															"comment",
															"reaction",
														]),
														sql`JSON_EXTRACT(${Db.notifications.data}, '$.comment.id') = ${path.id}`,
													),
												);
											await tx
												.delete(Db.notifications)
												.where(
													and(
														eq(Db.notifications.type, "reply"),
														sql`JSON_EXTRACT(${Db.notifications.data}, '$.parentCommentId') = ${path.id}`,
													),
												);
										}
										return true;
									}),
								);
								if (!deleted) {
									return yield* Effect.fail(new HttpApiError.NotFound());
								}
								return { success: true as const };
							}),
						),
					)
					.handle("createReaction", ({ path, payload, request }) =>
						withMappedErrors(
							createMobileComment({
								videoId: path.id,
								content: payload.content,
								timestamp: payload.timestamp,
								parentCommentId: null,
								type: "emoji",
							}),
						).pipe(withMobileVideoAccess(request, path.id)),
					)
					.handle("createUpload", ({ payload, request }) =>
						withMappedErrors(
							createUpload(payload, getMobilePublicOrigin(request)),
						),
					)
					.handle("updateUploadProgress", ({ path, payload }) =>
						withMappedErrors(
							Effect.gen(function* () {
								const user = yield* CurrentUser;
								const [video] = yield* database.use((db) =>
									db
										.select({ id: Db.videos.id })
										.from(Db.videos)
										.where(
											and(
												eq(Db.videos.id, path.id),
												eq(Db.videos.ownerId, user.id),
											),
										),
								);
								if (!video)
									return yield* Effect.fail(new HttpApiError.NotFound());

								yield* videos.updateUploadProgress({
									videoId: path.id,
									uploaded: Math.max(0, Math.trunc(payload.uploaded)),
									total: Math.max(0, Math.trunc(payload.total)),
									updatedAt: new Date(),
								});
								return { success: true as const };
							}),
						),
					)
					.handle("completeUpload", ({ path, payload }) =>
						withMappedErrors(
							Effect.gen(function* () {
								const user = yield* CurrentUser;
								const [video] = yield* database.use((db) =>
									db
										.select({
											id: Db.videos.id,
											ownerId: Db.videos.ownerId,
											bucketId: Db.videos.bucket,
											isScreenshot: Db.videos.isScreenshot,
										})
										.from(Db.videos)
										.where(
											and(
												eq(Db.videos.id, path.id),
												eq(Db.videos.ownerId, user.id),
											),
										),
								);
								if (!video)
									return yield* Effect.fail(new HttpApiError.NotFound());

								const prefix = `${user.id}/${path.id}/`;
								if (!payload.rawFileKey.startsWith(prefix)) {
									return yield* Effect.fail(new HttpApiError.BadRequest());
								}

								if (video.isScreenshot) {
									if (
										payload.rawFileKey !==
											`${prefix}screenshot/screen-capture.jpg` &&
										payload.rawFileKey !==
											`${prefix}screenshot/screen-capture.png`
									) {
										return yield* Effect.fail(new HttpApiError.BadRequest());
									}
									const maybeScreenshot = yield* VideosRepo.pipe(
										Effect.flatMap((repo) => repo.getById(path.id)),
									);
									if (Option.isNone(maybeScreenshot)) {
										return yield* Effect.fail(new HttpApiError.NotFound());
									}
									const [bucket] = yield* Storage.pipe(
										Effect.flatMap((storage) =>
											storage.getAccessForVideo(maybeScreenshot.value[0]),
										),
									);
									const head = yield* bucket
										.headObject(payload.rawFileKey)
										.pipe(Effect.catchAll(() => Effect.succeed(null)));
									if (!head) {
										return yield* Effect.fail(new HttpApiError.BadRequest());
									}
									// A presigned PUT can't cap the body size, so the limit is
									// enforced here on what actually landed.
									if ((head.ContentLength ?? 0) > MOBILE_SCREENSHOT_MAX_BYTES) {
										yield* videos
											.delete(path.id)
											.pipe(Effect.catchAll(() => Effect.void));
										return yield* Effect.fail(new HttpApiError.BadRequest());
									}
									yield* Effect.sync(() => revalidatePath("/dashboard/caps"));
									return { success: true as const };
								}

								if (payload.contentLength !== undefined) {
									yield* database.use((db) =>
										db
											.update(Db.videoUploads)
											.set({
												uploaded: payload.contentLength,
												total: payload.contentLength,
												updatedAt: new Date(),
											})
											.where(eq(Db.videoUploads.videoId, path.id)),
									);
								}

								yield* Effect.tryPromise(() =>
									startVideoProcessingWorkflow({
										videoId: path.id,
										userId: user.id,
										rawFileKey: payload.rawFileKey,
										bucketId: video.bucketId,
										processingMessage: "Starting video processing...",
										startFailureMessage:
											"Video uploaded, but processing could not start.",
										mode: "singlepart",
									}),
								).pipe(
									Effect.catchAll((error) =>
										Effect.logError(error).pipe(
											Effect.flatMap(() =>
												Effect.fail(new HttpApiError.InternalServerError()),
											),
										),
									),
								);

								return { success: true as const };
							}),
						),
					)
					.handle("createRecording", ({ payload, request }) =>
						withMappedErrors(
							createRecording(payload, getMobilePublicOrigin(request)),
						),
					)
					.handle("createRecordingUploadTargets", ({ path, payload }) =>
						withMappedErrors(
							createRecordingUploadTargets(path.id, payload.subpaths),
						),
					)
					.handle("completeRecording", ({ path, payload }) =>
						withMappedErrors(completeRecording(path.id, payload)),
					);
			}),
		),
	),
);

const handler = apiToHandler(ApiLive);

export const GET = handler;
export const POST = handler;
export const PUT = handler;
export const PATCH = handler;
export const DELETE = handler;
