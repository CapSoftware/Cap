@file:UseSerializers(StrictBooleanSerializer::class)

package so.cap.kit

import kotlinx.serialization.Serializable
import kotlinx.serialization.UseSerializers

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
