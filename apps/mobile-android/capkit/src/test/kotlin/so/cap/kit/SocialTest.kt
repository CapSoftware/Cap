package so.cap.kit

import java.time.Instant
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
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

    @Test
    fun markersBucketNearbyMomentsAndSkipUntimed() {
        val markers =
            TimelineMarkers.build(
                listOf(
                    comment("c1", at = 10.0, author = "sam"),
                    comment("c2", at = 11.0, author = "ana"),
                    comment("r1", CommentKind.EMOJI, content = "😂", at = 12.0),
                    comment("r2", CommentKind.EMOJI, content = "😂", at = 90.0),
                    comment("r3", CommentKind.EMOJI, content = "👍", at = 91.0),
                    comment("r4", CommentKind.EMOJI, content = "😂", at = 92.0),
                    comment("untimed", at = null),
                    comment("reply", at = 50.0, parent = "c1"),
                    comment("late", at = 500.0),
                ),
                duration = 100.0,
                buckets = 20,
            )
        assertEquals(3, markers.size)
        assertEquals(listOf("c1", "c2", "r1"), markers[0].commentIds)
        assertEquals(2, markers[0].textCount)
        assertEquals(listOf("sam", "ana"), markers[0].authors.map { it.id })
        assertNull(markers[0].leadingEmoji)
        assertEquals("😂", markers[1].leadingEmoji)
        assertEquals(1.0, markers[2].position, 0.0)
        assertTrue(
            TimelineMarkers.build(listOf(comment("c", at = 1.0)), duration = 0.0, buckets = 10)
                .isEmpty()
        )
    }

    @Test
    fun markersClampOrderAndCountLikeIOS() {
        val comments =
            listOf(
                comment("neg", at = -1.0),
                comment("nan", at = Double.NaN),
                comment("inf", at = Double.POSITIVE_INFINITY),
                comment("zero", at = 0.0, author = "u1"),
                comment("end", at = 100.0, author = "u2"),
                comment("almost", at = 99.999, author = "u3"),
                comment("b1", at = 55.0, author = "u1", minute = 3),
                comment("b2", at = 54.0, author = "u2", minute = 2),
                comment("b3", at = 53.0, author = "u3", minute = 1),
                comment("b4", at = 52.0, author = "u4", minute = 0),
                comment("b5", at = 51.0, author = "u1", minute = 4),
                comment("orphan", at = 30.0, parent = "gone"),
                comment(
                    "emoji-reply",
                    CommentKind.EMOJI,
                    content = "🙌",
                    at = 31.0,
                    parent = "gone",
                ),
                comment("t1", CommentKind.EMOJI, content = "👍", at = 71.0),
                comment("t2", CommentKind.EMOJI, content = "😂", at = 72.0),
                comment("t3", CommentKind.EMOJI, content = "👎", at = 73.0),
                comment("t4", CommentKind.EMOJI, content = "😂", at = 74.0),
                comment("t5", CommentKind.EMOJI, content = "👍", at = 74.5),
            )
        fun author(id: String) = CommentAuthor(id, id, null)
        assertEquals(
            listOf(
                TimelineMarker(
                    "zero",
                    0.0,
                    0.0,
                    listOf("zero"),
                    listOf(author("u1")),
                    emptyList(),
                    1,
                    0,
                ),
                TimelineMarker(
                    "emoji-reply",
                    31.0,
                    0.31,
                    listOf("emoji-reply"),
                    emptyList(),
                    listOf("🙌"),
                    0,
                    1,
                ),
                TimelineMarker(
                    "b5",
                    51.0,
                    0.51,
                    listOf("b5", "b4", "b3", "b2", "b1"),
                    listOf(author("u1"), author("u4"), author("u3")),
                    emptyList(),
                    5,
                    0,
                ),
                TimelineMarker(
                    "t1",
                    71.0,
                    0.71,
                    listOf("t1", "t2", "t3", "t4", "t5"),
                    emptyList(),
                    listOf("👍", "😂", "👎", "😂", "👍"),
                    0,
                    5,
                ),
                TimelineMarker(
                    "almost",
                    99.999,
                    0.9999899999999999,
                    listOf("almost", "end"),
                    listOf(author("u3"), author("u2")),
                    emptyList(),
                    2,
                    0,
                ),
            ),
            TimelineMarkers.build(comments, duration = 100.0, buckets = 10),
        )
        val markers = TimelineMarkers.build(comments, duration = 100.0, buckets = 10)
        assertEquals(listOf(1, 1, 5, 5, 2), markers.map { it.count })
        assertEquals(listOf(null, "🙌", null, "👍", null), markers.map { it.leadingEmoji })
        val one = TimelineMarkers.build(comments, duration = 100.0, buckets = 1).single()
        assertEquals("zero", one.id)
        assertEquals(14, one.count)
        assertEquals(
            listOf("y", "x", "z"),
            TimelineMarkers.build(
                    listOf(
                        comment("y", at = 5.0),
                        comment("x", at = 5.0),
                        comment("z", CommentKind.EMOJI, content = "👍", at = 5.0),
                    ),
                    duration = 10.0,
                    buckets = 4,
                )
                .single()
                .commentIds,
        )
        for ((duration, buckets) in
            listOf(
                100.0 to 0,
                100.0 to -1,
                Double.NaN to 10,
                Double.POSITIVE_INFINITY to 10,
                -5.0 to 10,
            )) {
            assertTrue(
                "$duration $buckets",
                TimelineMarkers.build(comments, duration, buckets).isEmpty(),
            )
        }
    }

    @Test
    fun noCueIsActiveOutsideEveryRange() {
        val cues =
            listOf(
                TranscriptCue(0, 1.0, 2.0, "a"),
                TranscriptCue(1, 3.0, 3.0, "b"),
                TranscriptCue(2, 6.0, 8.0, "c"),
            )
        assertNull(TranscriptCue.active(cues, 0.5))
        assertNull(TranscriptCue.active(cues, -1.0))
        assertNull(TranscriptCue.active(cues, 3.0))
        assertNull(TranscriptCue.active(cues, 8.0))
        assertNull(TranscriptCue.active(cues, Double.NaN))
        assertNull(TranscriptCue.active(cues, Double.POSITIVE_INFINITY))
        assertEquals(0, TranscriptCue.active(cues, 1.999)?.id)
        assertEquals(2, TranscriptCue.active(cues, 7.999)?.id)
    }

    @Test
    fun transcriptExports() {
        val cues =
            listOf(
                TranscriptCue(0, 0.0, 2.0, "Hello"),
                TranscriptCue(1, 2.5, 4.0, "there."),
                TranscriptCue(2, 70.0, 72.25, "Later"),
            )
        assertEquals("Hello there.\n\nLater", TranscriptExport.plainText(cues))
        val run = (0 until 13).map { TranscriptCue(it, it.toDouble(), it + 0.9, "w$it") }
        val paragraphs = TranscriptExport.plainText(run).split("\n\n")
        assertEquals(listOf(6, 6, 1), paragraphs.map { it.split(" ").size })
        assertEquals(run.joinToString(" ") { it.text }, paragraphs.joinToString(" "))
        assertEquals(
            "[0:00] Hello\n[0:02] there.\n[1:10] Later",
            TranscriptExport.timestamped(cues),
        )
        assertTrue(
            TranscriptExport.vtt(cues).startsWith("WEBVTT\n\n00:00:00.000 --> 00:00:02.000\nHello")
        )
        assertTrue("00:01:10.000 --> 00:01:12.250" in TranscriptExport.vtt(cues))
        assertEquals(
            listOf("Hello", "there.", "Later"),
            WebVtt.parse(TranscriptExport.vtt(cues)).map { it.text },
        )
    }

    @Test
    fun exportsHandleOddCuesLikeIOS() {
        val cues =
            listOf(
                TranscriptCue(0, -3.0, 0.0005, " a "),
                TranscriptCue(1, 1.9995, 3599.9996, "  "),
                TranscriptCue(2, 3.9, 360000.5, "b\nc"),
                TranscriptCue(3, 360002.4, Double.NaN, "d"),
                TranscriptCue(4, 0.0, 1.0, "e"),
                TranscriptCue(5, 5.0, 4.0, "f"),
                TranscriptCue(6, 5.99, 6.0, "g"),
            )
        assertEquals("a\n\nb\nc d\n\ne\n\nf g", TranscriptExport.plainText(cues))
        assertEquals(
            "[0:00]  a \n[0:01]   \n[0:03] b\nc\n[100:00:02] d\n[0:00] e\n[0:05] f\n[0:05] g",
            TranscriptExport.timestamped(cues),
        )
        assertEquals(
            "WEBVTT\n\n00:00:00.000 --> 00:00:00.001\n a \n\n00:00:02.000 --> 01:00:00.000\n  \n\n00:00:03.900 --> 100:00:00.500\nb\nc\n\n100:00:02.400 --> 00:00:00.000\nd\n\n00:00:00.000 --> 00:00:01.000\ne\n\n00:00:05.000 --> 00:00:04.000\nf\n\n00:00:05.990 --> 00:00:06.000\ng\n",
            TranscriptExport.vtt(cues),
        )
        assertEquals("", TranscriptExport.plainText(emptyList()))
        assertEquals("", TranscriptExport.timestamped(emptyList()))
        assertEquals("WEBVTT\n\n\n", TranscriptExport.vtt(emptyList()))
        val stamps =
            mapOf(
                0.0005 to "00:00:00.001",
                0.0015 to "00:00:00.002",
                0.0025 to "00:00:00.003",
                59.9995 to "00:01:00.000",
                3599.9995 to "01:00:00.000",
                1e9 to "277777:46:40.000",
            )
        for ((time, stamp) in stamps) {
            val text = TranscriptExport.vtt(listOf(TranscriptCue(0, time, time, "x")))
            assertEquals(time.toString(), "WEBVTT\n\n$stamp --> $stamp\nx\n", text)
        }
    }
}
