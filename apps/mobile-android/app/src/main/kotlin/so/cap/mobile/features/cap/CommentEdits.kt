package so.cap.mobile.features.cap

import kotlinx.coroutines.sync.Mutex
import so.cap.kit.CapComment

class CommentEdits {
    var count = 0
        private set

    var deleted = emptySet<String>()
        private set

    private var created = emptyList<Pair<Int, CapComment>>()

    internal val pages = mutableSetOf<CapDetailModel>()

    fun createdSince(asked: Int, served: Set<String>): List<CapComment> =
        created
            .filter { (edit, comment) -> edit > asked && comment.id !in served }
            .map { it.second }

    fun recordCreated(comment: CapComment) {
        count += 1
        created = created + (count to comment)
    }

    var capEditedAt = 0
        private set

    fun recordCapEdit() {
        count += 1
        capEditedAt = count
    }

    fun recordDeleted(id: String) {
        deleted = deleted + id
    }

    fun recordRestored(id: String) {
        deleted = deleted - id
    }

    internal val sending = Mutex()

    internal var unsent = CommentDraft()

    internal var failed = emptyList<CapComment>()
}
