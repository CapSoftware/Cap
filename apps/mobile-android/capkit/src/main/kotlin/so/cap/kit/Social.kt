package so.cap.kit

object Reactions {
    val emojis = listOf("😂", "😍", "😮", "🙌", "👍", "👎")
}

data class CommentThread(val root: CapComment, val replies: List<CapComment>) {
    val id: String
        get() = root.id
}

object CommentThreads {
    private const val MAX_DEPTH = 16
    private val order = compareBy<CapComment>({ it.createdAt }, { it.id })

    fun build(comments: List<CapComment>): List<CommentThread> {
        val text = comments.filter { it.type == CommentKind.TEXT }
        val byId = mutableMapOf<String, CapComment>()
        for (comment in text) byId.putIfAbsent(comment.id, comment)

        fun rootId(comment: CapComment): String? {
            var current = comment
            repeat(MAX_DEPTH) {
                val parent =
                    current.parentCommentId?.takeIf { it.isNotEmpty() } ?: return current.id
                current = byId[parent] ?: return null
            }
            return null
        }

        val replies = mutableMapOf<String, MutableList<CapComment>>()
        val roots = mutableListOf<CapComment>()
        for (comment in text) {
            val root = rootId(comment) ?: continue
            if (root == comment.id) roots += comment
            else replies.getOrPut(root) { mutableListOf() } += comment
        }
        return roots.sortedWith(order).map { root ->
            CommentThread(root, replies[root.id].orEmpty().sortedWith(order))
        }
    }
}
