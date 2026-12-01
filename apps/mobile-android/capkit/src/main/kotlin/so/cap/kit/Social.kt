package so.cap.kit

import java.util.Locale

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

data class TimelineMarker(
    val id: String,
    val time: Double,
    val position: Double,
    val commentIds: List<String>,
    val authors: List<CommentAuthor>,
    val emojis: List<String>,
    val textCount: Int,
    val reactionCount: Int,
) {
    val count: Int
        get() = textCount + reactionCount

    val leadingEmoji: String?
        get() {
            if (textCount != 0) return null
            return emojis
                .groupingBy { it }
                .eachCount()
                .entries
                .maxWithOrNull(
                    compareBy<Map.Entry<String, Int>> { it.value }.thenByDescending { it.key }
                )
                ?.key
        }
}

object TimelineMarkers {
    private const val MAX_AUTHORS = 3

    fun build(comments: List<CapComment>, duration: Double, buckets: Int): List<TimelineMarker> {
        if (!duration.isFinite() || duration <= 0 || buckets <= 0) return emptyList()
        val threads = CommentThreads.build(comments).map { it.id }.toSet()
        val groups = sortedMapOf<Int, MutableList<CapComment>>()
        for (comment in comments) {
            val time = comment.timestamp?.takeIf { it.isFinite() && it >= 0 } ?: continue
            if (comment.type == CommentKind.TEXT && comment.id !in threads) continue
            val index = minOf(buckets - 1, (minOf(time, duration) / duration * buckets).toInt())
            groups.getOrPut(index) { mutableListOf() } += comment
        }
        return groups.values.map { group ->
            val items = group.sortedBy { it.timestamp }
            val time = minOf(items.first().timestamp ?: 0.0, duration)
            val text = items.filter { it.type == CommentKind.TEXT }
            TimelineMarker(
                id = items.first().id,
                time = time,
                position = time / duration,
                commentIds = items.map { it.id },
                authors = text.map { it.author }.distinctBy { it.id }.take(MAX_AUTHORS),
                emojis = items.filter { it.type == CommentKind.EMOJI }.map { it.content },
                textCount = text.size,
                reactionCount = items.size - text.size,
            )
        }
    }
}

object TranscriptExport {
    private const val PARAGRAPH_GAP_SECONDS = 2
    private const val PARAGRAPH_CUES = 6

    fun plainText(cues: List<TranscriptCue>): String {
        val paragraphs = mutableListOf<MutableList<String>>()
        var previousEnd: Double? = null
        for (cue in cues) {
            val text = cue.text.trim()
            if (text.isEmpty()) continue
            val last = paragraphs.lastOrNull()
            if (
                last != null &&
                    previousEnd != null &&
                    cue.start - previousEnd < PARAGRAPH_GAP_SECONDS &&
                    last.size < PARAGRAPH_CUES
            ) {
                last += text
            } else {
                paragraphs += mutableListOf(text)
            }
            previousEnd = cue.end
        }
        return paragraphs.joinToString("\n\n") { it.joinToString(" ") }
    }

    fun timestamped(cues: List<TranscriptCue>): String =
        cues.joinToString("\n") { "[${CapFormat.timestamp(it.start)}] ${it.text}" }

    fun vtt(cues: List<TranscriptCue>): String {
        fun stamp(seconds: Double): String {
            val millis = Math.round(maxOf(0.0, seconds) * 1000)
            return String.format(
                Locale.ROOT,
                "%02d:%02d:%02d.%03d",
                millis / 3_600_000,
                (millis / 60_000) % 60,
                (millis / 1000) % 60,
                millis % 1000,
            )
        }
        val body =
            cues.joinToString("\n\n") { "${stamp(it.start)} --> ${stamp(it.end)}\n${it.text}" }
        return "WEBVTT\n\n$body\n"
    }
}
