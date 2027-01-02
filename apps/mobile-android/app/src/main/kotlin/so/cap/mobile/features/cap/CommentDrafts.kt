package so.cap.mobile.features.cap

import kotlinx.serialization.Serializable
import so.cap.kit.CapComment
import so.cap.kit.CapId
import so.cap.kit.SnapshotCache

data class CommentDraft(
    val text: String = "",
    val parent: CapComment? = null,
    val timestamp: Double? = null,
    val editing: CapComment? = null,
) {
    val isEmpty: Boolean
        get() = text.isBlank() && parent == null && editing == null
}

@Serializable
internal data class SavedDraft(
    val text: String,
    val timestamp: Double? = null,
    val parentId: String? = null,
)

class CommentDrafts(private val cache: SnapshotCache, private val userId: String) {
    internal suspend fun read(id: CapId): SavedDraft? =
        cache.read(SavedDraft.serializer(), userId, key(id))

    internal suspend fun write(id: CapId, draft: CommentDraft) {
        if (draft.text.isBlank() || draft.editing != null) {
            cache.remove(userId, key(id))
        } else {
            cache.write(
                SavedDraft.serializer(),
                SavedDraft(draft.text, draft.timestamp, draft.parent?.id),
                userId,
                key(id),
            )
        }
    }

    private fun key(id: CapId) = "comment-draft-${id.rawValue}"
}
