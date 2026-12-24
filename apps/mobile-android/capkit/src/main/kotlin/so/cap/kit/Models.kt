@file:UseSerializers(
    StrictBooleanSerializer::class,
    NumberSerializer::class,
    InstantSerializer::class,
)

package so.cap.kit

import java.time.Instant
import kotlin.math.abs
import kotlinx.serialization.KSerializer
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.UseSerializers
import kotlinx.serialization.builtins.nullable
import kotlinx.serialization.descriptors.PrimitiveKind
import kotlinx.serialization.descriptors.PrimitiveSerialDescriptor
import kotlinx.serialization.descriptors.SerialDescriptor
import kotlinx.serialization.encoding.Decoder
import kotlinx.serialization.encoding.Encoder

@Serializable(with = MemberRole.Serializer::class)
enum class MemberRole(override val rawValue: String) : RawValue {
    OWNER("owner"),
    ADMIN("admin"),
    MEMBER("member");

    val canManage: Boolean
        get() = this == OWNER || this == ADMIN

    val displayName: String
        get() =
            when (this) {
                OWNER -> "Owner"
                ADMIN -> "Admin"
                MEMBER -> "Member"
            }

    internal object Serializer : RawValueSerializer<MemberRole>("MemberRole", entries, MEMBER)
}

enum class PushEnvironment(override val rawValue: String) : RawValue {
    SANDBOX("sandbox"),
    PRODUCTION("production"),
}

@Serializable
data class NotificationPreferences(
    val comments: Boolean,
    val replies: Boolean,
    val views: Boolean,
    val anonymousViews: Boolean,
    val reactions: Boolean,
) {
    enum class Kind(override val rawValue: String) : RawValue {
        COMMENTS("comments"),
        REPLIES("replies"),
        VIEWS("views"),
        ANONYMOUS_VIEWS("anonymousViews"),
        REACTIONS("reactions"),
    }

    operator fun get(kind: Kind): Boolean =
        when (kind) {
            Kind.COMMENTS -> comments
            Kind.REPLIES -> replies
            Kind.VIEWS -> views
            Kind.ANONYMOUS_VIEWS -> anonymousViews
            Kind.REACTIONS -> reactions
        }

    fun with(kind: Kind, enabled: Boolean): NotificationPreferences =
        when (kind) {
            Kind.COMMENTS -> copy(comments = enabled)
            Kind.REPLIES -> copy(replies = enabled)
            Kind.VIEWS -> copy(views = enabled)
            Kind.ANONYMOUS_VIEWS -> copy(anonymousViews = enabled)
            Kind.REACTIONS -> copy(reactions = enabled)
        }
}

@Serializable
data class CapUser(
    val id: String,
    val name: String?,
    val lastName: String?,
    val email: String,
    val imageUrl: String?,
    val activeOrganizationId: String,
) {
    val displayName: String
        get() {
            val full =
                listOfNotNull(name, lastName)
                    .map { it.trim() }
                    .filter { it.isNotEmpty() }
                    .joinToString(" ")
            if (full.isNotEmpty()) return full
            return email.split('@').firstOrNull { it.isNotEmpty() } ?: email
        }
}

@Serializable
data class Organization(
    val id: String,
    val name: String,
    val iconUrl: String?,
    val role: MemberRole,
)

@Serializable(with = SpaceKind.Serializer::class)
enum class SpaceKind(override val rawValue: String) : RawValue {
    ORGANIZATION("organization"),
    SPACE("space");

    internal object Serializer : RawValueSerializer<SpaceKind>("SpaceKind", entries, SPACE)
}

@Serializable(with = SpacePrivacy.Serializer::class)
enum class SpacePrivacy(override val rawValue: String) : RawValue {
    PUBLIC("Public"),
    PRIVATE("Private");

    internal object Serializer : RawValueSerializer<SpacePrivacy>("SpacePrivacy", entries, PRIVATE)
}

@Serializable
data class Space(
    val id: String,
    val name: String,
    val iconUrl: String?,
    val kind: SpaceKind,
    val privacy: SpacePrivacy,
    val role: MemberRole?,
    val canManage: Boolean,
    val hasPassword: Boolean,
)

@Serializable(with = FolderColor.Serializer::class)
enum class FolderColor(override val rawValue: String) : RawValue {
    NORMAL("normal"),
    BLUE("blue"),
    RED("red"),
    YELLOW("yellow");

    val displayName: String
        get() =
            when (this) {
                NORMAL -> "Default"
                BLUE -> "Blue"
                RED -> "Red"
                YELLOW -> "Yellow"
            }

    internal object Serializer : RawValueSerializer<FolderColor>("FolderColor", entries, NORMAL)

    internal object Lenient : LenientSerializer<FolderColor>(Serializer, NORMAL)
}

@Serializable
data class Folder(
    val id: String,
    val name: String,
    @Serializable(with = FolderColor.Lenient::class) val color: FolderColor = FolderColor.NORMAL,
    val parentId: String?,
    @Serializable(with = LenientCountSerializer::class) val videoCount: Int = 0,
)

@Serializable(with = UploadPhase.Serializer::class)
enum class UploadPhase(override val rawValue: String) : RawValue {
    UPLOADING("uploading"),
    PROCESSING("processing"),
    GENERATING_THUMBNAIL("generating_thumbnail"),
    COMPLETE("complete"),
    ERROR("error");

    internal object Serializer : RawValueSerializer<UploadPhase>("UploadPhase", entries, PROCESSING)

    internal object Lenient : LenientSerializer<UploadPhase>(Serializer, PROCESSING)
}

@Serializable
data class UploadProgress(
    @Serializable(with = LenientNumberSerializer::class) val uploaded: Double = 0.0,
    @Serializable(with = LenientNumberSerializer::class) val total: Double = 0.0,
    @Serializable(with = UploadPhase.Lenient::class)
    val phase: UploadPhase = UploadPhase.PROCESSING,
    @Serializable(with = LenientNumberSerializer::class) val processingProgress: Double = 0.0,
    val processingMessage: String?,
    val processingError: String?,
) {
    val fractionCompleted: Double
        get() =
            when (phase) {
                UploadPhase.UPLOADING ->
                    if (total > 0) (uploaded / total).coerceIn(0.0, 1.0) else 0.0
                UploadPhase.PROCESSING,
                UploadPhase.GENERATING_THUMBNAIL -> (processingProgress / 100).coerceIn(0.0, 1.0)
                UploadPhase.COMPLETE -> 1.0
                UploadPhase.ERROR -> 0.0
            }

    val statusText: String
        get() =
            when (phase) {
                UploadPhase.UPLOADING -> "Uploading"
                UploadPhase.PROCESSING -> processingMessage ?: "Processing"
                UploadPhase.GENERATING_THUMBNAIL -> "Generating thumbnail"
                UploadPhase.COMPLETE -> "Ready"
                UploadPhase.ERROR -> "Processing failed"
            }

    internal object Lenient : LenientSerializer<UploadProgress?>(serializer().nullable, null)
}

enum class LinkAccess(override val rawValue: String) : RawValue {
    ANYONE("anyone"),
    RESTRICTED("restricted");

    internal object Serializer : RawValueSerializer<LinkAccess>("LinkAccess", entries)

    internal object Lenient : LenientSerializer<LinkAccess?>(Serializer.nullable, null)
}

@Serializable
data class SharingAudience(
    val hasOrganizationRestriction: Boolean,
    val canOpenToAnyone: Boolean,
)

@Serializable
data class CapSummary(
    val id: String,
    val shareUrl: String,
    val title: String,
    val createdAt: Instant,
    val updatedAt: Instant,
    val ownerId: String?,
    @Serializable(with = EmptyWhenNullSerializer::class) val ownerName: String = "",
    @Serializable(with = LenientNullableNumberSerializer::class) val durationSeconds: Double?,
    val thumbnailUrl: String?,
    val thumbnailCacheKey: String?,
    val folderId: String?,
    @SerialName("public") val isPublic: Boolean,
    @SerialName("protected")
    @Serializable(with = FalseWhenNullSerializer::class)
    val isProtected: Boolean = false,
    @Serializable(with = LenientCountSerializer::class) val viewCount: Int = 0,
    @Serializable(with = LenientCountSerializer::class) val commentCount: Int = 0,
    @Serializable(with = LenientCountSerializer::class) val reactionCount: Int = 0,
    @Serializable(with = UploadProgress.Lenient::class) val upload: UploadProgress?,
    val ownedByCurrentUser: Boolean?,
    @Serializable(with = LinkAccess.Lenient::class) val linkAccess: LinkAccess? = null,
    @Serializable(with = LenientNullableBooleanSerializer::class)
    val linkRestricted: Boolean? = null,
) {
    fun isOwned(userId: String?): Boolean {
        if (ownedByCurrentUser != null) return ownedByCurrentUser
        if (userId == null || ownerId == null) return false
        return ownerId == userId
    }

    val isProcessing: Boolean
        get() =
            upload != null &&
                upload.phase != UploadPhase.COMPLETE &&
                upload.phase != UploadPhase.ERROR
}

@Serializable(with = CommentKind.Serializer::class)
enum class CommentKind(override val rawValue: String) : RawValue {
    TEXT("text"),
    EMOJI("emoji");

    internal object Serializer : RawValueSerializer<CommentKind>("CommentKind", entries, TEXT)
}

@Serializable data class CommentAuthor(val id: String, val name: String?, val imageUrl: String?)

@Serializable
data class CapComment(
    val id: String,
    val videoId: String,
    val type: CommentKind,
    val content: String,
    val timestamp: Double?,
    val parentCommentId: String?,
    val createdAt: Instant,
    val updatedAt: Instant,
    val author: CommentAuthor,
)

@Serializable data class Chapter(val title: String, val start: Double)

@Serializable(with = TranscriptionStatus.Serializer::class)
enum class TranscriptionStatus(override val rawValue: String) : RawValue {
    PROCESSING("PROCESSING"),
    COMPLETE("COMPLETE"),
    ERROR("ERROR"),
    SKIPPED("SKIPPED"),
    NO_AUDIO("NO_AUDIO");

    internal object Serializer :
        RawValueSerializer<TranscriptionStatus>("TranscriptionStatus", entries, SKIPPED)

    internal object Lenient : LenientSerializer<TranscriptionStatus?>(Serializer.nullable, null)
}

@Serializable
data class ViewerSettings(
    @Serializable(with = LenientFalseSerializer::class) val disableSummary: Boolean = false,
    @Serializable(with = LenientFalseSerializer::class) val disableCaptions: Boolean = false,
    @Serializable(with = LenientFalseSerializer::class) val disableChapters: Boolean = false,
    @Serializable(with = LenientFalseSerializer::class) val disableReactions: Boolean = false,
    @Serializable(with = LenientFalseSerializer::class) val disableTranscript: Boolean = false,
    @Serializable(with = LenientFalseSerializer::class) val disableComments: Boolean = false,
) {
    internal object Lenient : LenientSerializer<ViewerSettings>(serializer(), ViewerSettings())
}

@Serializable
data class CapViewer(
    @Serializable(with = ViewerSettings.Lenient::class)
    val settings: ViewerSettings = ViewerSettings(),
    @Serializable(with = PlaybackSpeedSerializer::class) val defaultPlaybackSpeed: Float = 1.2f,
    @Serializable(with = LenientFalseSerializer::class) val canDownload: Boolean = false,
    @Serializable(with = LenientFalseSerializer::class) val isScreenshot: Boolean = false,
    @Serializable(with = LenientFalseSerializer::class) val overShareLimit: Boolean = false,
    @Serializable(with = LenientNullableStringSerializer::class) val ownerImageUrl: String? = null,
    @Serializable(with = LenientNullableStringSerializer::class)
    val aiGenerationStatus: String? = null,
) {
    val isGeneratingAi: Boolean
        get() = aiGenerationStatus == "QUEUED" || aiGenerationStatus == "PROCESSING"

    internal object Lenient : LenientSerializer<CapViewer>(serializer(), CapViewer())

    internal object PlaybackSpeedSerializer : KSerializer<Float> {
        private val lenient = LenientSerializer(NumberSerializer, 1.2)

        override val descriptor: SerialDescriptor =
            PrimitiveSerialDescriptor("so.cap.kit.PlaybackSpeed", PrimitiveKind.FLOAT)

        override fun serialize(encoder: Encoder, value: Float) = encoder.encodeFloat(value)

        override fun deserialize(decoder: Decoder): Float =
            nearestSpeed(lenient.deserialize(decoder))
    }

    companion object {
        val PLAYBACK_SPEEDS = listOf(0.5f, 0.75f, 1f, 1.2f, 1.5f, 1.75f, 2f)

        fun nearestSpeed(value: Double): Float {
            if (!value.isFinite() || value <= 0) return 1.2f
            return PLAYBACK_SPEEDS.minBy { abs(it.toDouble() - value) }
        }
    }
}

@Serializable(with = CapAccessStatus.Serializer::class)
enum class CapAccessStatus(override val rawValue: String) : RawValue {
    GRANTED("granted"),
    PASSWORD_REQUIRED("password_required"),
    RESTRICTED("restricted"),
    UNKNOWN("unknown");

    internal object Serializer :
        RawValueSerializer<CapAccessStatus>("CapAccessStatus", entries, UNKNOWN)
}

@Serializable internal data class CapAccessResponse(val status: CapAccessStatus)

@Serializable internal data class CapUnlock(val accessToken: String, val expiresAt: Instant)

@Serializable
data class CapDetail(
    val cap: CapSummary,
    val summary: String?,
    @Serializable(with = LossyListSerializer::class) val chapters: List<Chapter> = emptyList(),
    @Serializable(with = TranscriptionStatus.Lenient::class)
    val transcriptionStatus: TranscriptionStatus?,
    @Serializable(with = LossyListSerializer::class) val comments: List<CapComment> = emptyList(),
    val shareUrl: String,
    @Serializable(with = CapViewer.Lenient::class) val viewer: CapViewer = CapViewer(),
)

/** The page of a Cap whose details couldn't be fetched. */
fun CapSummary.alone(): CapDetail =
    CapDetail(cap = this, summary = null, transcriptionStatus = null, shareUrl = shareUrl)

@Serializable
data class CapsPage(
    @Serializable(with = LossyListSerializer::class) val folders: List<Folder> = emptyList(),
    @Serializable(with = LossyListSerializer::class) val caps: List<CapSummary> = emptyList(),
    @Serializable(with = CountSerializer::class) val page: Int,
    @Serializable(with = CountSerializer::class) val limit: Int,
    @Serializable(with = CountSerializer::class) val total: Int,
    @Serializable(with = LenientNullableCountSerializer::class) val collectionTotal: Int?,
    val hasMore: Boolean,
)

@Serializable data class CapStatus(val id: String, val upload: UploadProgress?)

@Serializable internal data class CapStatusesResponse(val caps: List<CapStatus>)

@Serializable
data class Bootstrap(
    val user: CapUser,
    @Serializable(with = LossyListSerializer::class)
    val organizations: List<Organization> = emptyList(),
    val activeOrganizationId: String?,
    @Serializable(with = LossyListSerializer::class) val rootFolders: List<Folder> = emptyList(),
    @Serializable(with = LossyListSerializer::class) val spaces: List<Space> = emptyList(),
) {
    val activeOrganization: Organization?
        get() {
            val id = activeOrganizationId ?: user.activeOrganizationId
            return organizations.firstOrNull { it.id == id }
        }
}

@Serializable(with = PlaybackKind.Serializer::class)
enum class PlaybackKind(override val rawValue: String) : RawValue {
    MP4("mp4"),
    HLS("hls");

    internal object Serializer : RawValueSerializer<PlaybackKind>("PlaybackKind", entries, MP4)
}

@Serializable
data class Playback(val kind: PlaybackKind, val url: String, val transcriptUrl: String?)

@Serializable data class DownloadLink(val fileName: String, val url: String)

enum class AnalyticsRange(override val rawValue: String) : RawValue {
    DAY("24h"),
    WEEK("7d"),
    MONTH("30d"),
    LIFETIME("lifetime");

    val title: String
        get() =
            when (this) {
                DAY -> "24H"
                WEEK -> "7D"
                MONTH -> "30D"
                LIFETIME -> "All"
            }

    val accessibilityTitle: String
        get() =
            when (this) {
                DAY -> "Last 24 hours"
                WEEK -> "Last 7 days"
                MONTH -> "Last 30 days"
                LIFETIME -> "All time"
            }

    val usesHourlyBuckets: Boolean
        get() = this == DAY
}

@Serializable
data class AnalyticsBreakdown(
    val name: String,
    val subtitle: String?,
    @Serializable(with = LenientCountSerializer::class) val views: Int = 0,
    @Serializable(with = LenientNumberSerializer::class) val percentage: Double = 0.0,
    @SerialName("id") val capId: String? = null,
) {
    val id: String
        get() = listOf(capId.orEmpty(), name, subtitle.orEmpty()).joinToString("|")
}

@Serializable
data class AnalyticsCounts(
    @Serializable(with = LenientCountSerializer::class) val caps: Int = 0,
    @Serializable(with = LenientCountSerializer::class) val views: Int = 0,
    @Serializable(with = LenientCountSerializer::class) val comments: Int = 0,
    @Serializable(with = LenientCountSerializer::class) val reactions: Int = 0,
)

@Serializable
data class AnalyticsPoint(
    val bucket: String,
    @Serializable(with = LenientCountSerializer::class) val caps: Int = 0,
    @Serializable(with = LenientCountSerializer::class) val views: Int = 0,
    @Serializable(with = LenientCountSerializer::class) val comments: Int = 0,
    @Serializable(with = LenientCountSerializer::class) val reactions: Int = 0,
) {
    val date: Instant?
        get() = CapJson.parseDate(bucket)
}

@Serializable
data class AnalyticsBreakdowns(
    @Serializable(with = LossyListSerializer::class)
    val countries: List<AnalyticsBreakdown> = emptyList(),
    @Serializable(with = LossyListSerializer::class)
    val cities: List<AnalyticsBreakdown> = emptyList(),
    @Serializable(with = LossyListSerializer::class)
    val browsers: List<AnalyticsBreakdown> = emptyList(),
    @Serializable(with = LossyListSerializer::class)
    val operatingSystems: List<AnalyticsBreakdown> = emptyList(),
    @Serializable(with = LossyListSerializer::class)
    val devices: List<AnalyticsBreakdown> = emptyList(),
    @Serializable(with = LossyListSerializer::class)
    val topCaps: List<AnalyticsBreakdown> = emptyList(),
)

@Serializable
data class AnalyticsData(
    val capName: String?,
    val counts: AnalyticsCounts,
    @Serializable(with = LossyListSerializer::class) val chart: List<AnalyticsPoint> = emptyList(),
    val breakdowns: AnalyticsBreakdowns,
)

@Serializable data class AnalyticsResponse(val available: Boolean, val data: AnalyticsData?)

@Serializable
data class OrganizationSettings(
    val id: String,
    val name: String,
    val role: MemberRole,
    val canManage: Boolean,
    val iconUrl: String?,
    val allowedEmailDomain: String?,
    val customDomain: String?,
    val domainVerified: Boolean,
    @Serializable(with = LenientFalseSerializer::class)
    val allowPublicLinkOverride: Boolean = false,
)

@Serializable data class LoomImportResult(val id: String, val shareUrl: String)

@Serializable
sealed interface UploadTarget {
    val url: String

    @Serializable
    @SerialName("s3Post")
    data class S3Post(override val url: String, val fields: Map<String, String>) : UploadTarget

    @Serializable
    @SerialName("put")
    data class Put(override val url: String, val headers: Map<String, String>) : UploadTarget

    @Serializable
    @SerialName("driveResumable")
    data class DriveResumable(override val url: String, val headers: Map<String, String>) :
        UploadTarget
}

@Serializable
data class UploadCreated(
    val id: String,
    val shareUrl: String,
    val rawFileKey: String,
    val upload: UploadTarget,
)

@Serializable data class ApiKeySession(val apiKey: String, val userId: String)

@Serializable
data class AuthConfig(
    val appleAuthAvailable: Boolean,
    val googleAuthAvailable: Boolean,
    val workosAuthAvailable: Boolean,
) {
    companion object {
        val FALLBACK =
            AuthConfig(
                appleAuthAvailable = true,
                googleAuthAvailable = true,
                workosAuthAvailable = true,
            )
    }
}

@Serializable data class PlanStatus(val upgraded: Boolean, val stripeSubscriptionStatus: String?)

enum class ContentReportReason(override val rawValue: String) : RawValue {
    HARASSMENT("harassment"),
    HATE("hate"),
    SEXUAL("sexual"),
    VIOLENCE("violence"),
    COPYRIGHT("copyright"),
    OTHER("other");

    val title: String
        get() =
            when (this) {
                HARASSMENT -> "Harassment or bullying"
                HATE -> "Hate speech"
                SEXUAL -> "Sexual content"
                VIOLENCE -> "Violence or threats"
                COPYRIGHT -> "Copyright infringement"
                OTHER -> "Other concern"
            }
}
