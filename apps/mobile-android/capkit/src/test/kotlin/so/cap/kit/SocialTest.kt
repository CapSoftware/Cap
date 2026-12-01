package so.cap.kit

import java.time.Instant
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

private fun comment(
    id: String,
    kind: CommentKind = CommentKind.TEXT,
    content: String = "hi",
    at: Double? = null,
    parent: String? = null,
    author: String = "a",
    minute: Int = 0,
): CapComment {
    val date = Instant.ofEpochSecond(1_700_000_000L + minute * 60L)
    return CapComment(
        id,
        "v",
        kind,
        content,
        at,
        parent,
        date,
        date,
        CommentAuthor(author, author, null),
    )
}

class SocialTest {
    private fun shape(threads: List<CommentThread>) = threads.map { thread ->
        thread.id to thread.replies.map { it.id }
    }

    @Test
    fun threadsAreOneLevelDeepOldestFirst() {
        val threads =
            CommentThreads.build(
                listOf(
                    comment("b", minute = 2),
                    comment("a", minute = 1),
                    comment("a1", parent = "a", minute = 3),
                    comment("a1x", parent = "a1", minute = 4),
                    comment("orphan", parent = "gone", minute = 5),
                    comment("r", CommentKind.EMOJI, content = "👍", minute = 6),
                    comment("empty-parent", parent = "", minute = 7),
                )
            )
        assertEquals(listOf("a", "b", "empty-parent"), threads.map { it.id })
        assertEquals(listOf("a1", "a1x"), threads[0].replies.map { it.id })
    }

    @Test
    fun threadingSurvivesParentCycles() {
        val threads =
            CommentThreads.build(listOf(comment("x", parent = "y"), comment("y", parent = "x")))
        assertTrue(threads.isEmpty())
    }

    @Test
    fun threadsFollowParentsForSixteenStepsAndNoFurther() {
        val chain =
            listOf(comment("c0")) +
                (1..18).map { comment("c$it", parent = "c${it - 1}", minute = it) }
        assertEquals(
            listOf("c0" to (1..15).map { "c$it" }),
            shape(CommentThreads.build(chain)),
        )
        assertEquals(
            listOf("c0" to (1..14).map { "c$it" }),
            shape(CommentThreads.build(chain.take(15))),
        )
    }

    @Test
    fun threadsOrderTiesByIdAndIgnoreWhatIsNotAThread() {
        assertEquals(
            listOf("B" to emptyList(), "a" to listOf("a0", "a1"), "b" to emptyList()),
            shape(
                CommentThreads.build(
                    listOf(
                        comment("b"),
                        comment("a"),
                        comment("B"),
                        comment("a1", parent = "a"),
                        comment("a0", parent = "a"),
                    )
                )
            ),
        )
        assertEquals(
            listOf("t" to listOf("r")),
            shape(
                CommentThreads.build(listOf(comment("r", parent = "t"), comment("t", minute = 5)))
            ),
        )
        val notThreads =
            listOf(
                comment("e", CommentKind.EMOJI, content = "👍"),
                comment("reply-to-reaction", parent = "e", minute = 1),
                comment(
                    "reaction-reply",
                    CommentKind.EMOJI,
                    content = "👍",
                    parent = "t",
                    minute = 1,
                ),
                comment("self", parent = "self"),
                comment("t", minute = 2),
            )
        assertEquals(listOf("t" to emptyList<String>()), shape(CommentThreads.build(notThreads)))
        assertEquals(emptyList<CommentThread>(), CommentThreads.build(emptyList()))
    }

    @Test
    fun viewerDecodesDefensively() {
        val viewer =
            CapJson.json.decodeFromString(
                CapViewer.serializer(),
                """{"settings":{"disableComments":true,"disableCaptions":"yes"},"defaultPlaybackSpeed":99,"canDownload":true}""",
            )
        assertTrue(viewer.settings.disableComments)
        assertFalse(viewer.settings.disableCaptions)
        assertEquals(2f, viewer.defaultPlaybackSpeed)
        assertTrue(viewer.canDownload)
        assertFalse(viewer.overShareLimit)
        assertEquals(1.2f, CapViewer.nearestSpeed(Double.NaN))
        assertEquals(1.2f, CapViewer.nearestSpeed(1.16))
    }
}
