package so.cap.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class TranscriptTest {
    private fun cues(vararg timed: Pair<Double, String>, length: Double = 1.0) =
        timed.mapIndexed { index, (start, text) ->
            TranscriptCue(index, start, start + length, text)
        }

    @Test
    fun captionFragmentsBecomeSentences() {
        val text =
            TranscriptText.of(
                cues(
                    0.0 to "So this next part,",
                    1.0 to "the one about billing and seats is",
                    2.0 to "short.",
                    3.0 to "Then we look at version 0.6.2 again.",
                )
            )

        assertEquals(
            listOf(
                "So this next part, the one about billing and seats is short.",
                "Then we look at version 0.6.2 again.",
            ),
            text.sentences.map { it.text },
        )
        assertEquals(listOf(0.0, 3.0), text.sentences.map { it.start })
        assertEquals(3.0, text.sentences.first().end, 0.0)
        assertEquals(1, text.paragraphs.size)
    }

    @Test
    fun aCueWithTwoSentencesGivesEachItsOwnMoment() {
        val text = TranscriptText.of(cues(10.0 to "Yes. Then go.", length = 13.0))

        assertEquals(listOf("Yes.", "Then go."), text.sentences.map { it.text })
        assertEquals(listOf(10.0, 15.0), text.sentences.map { it.start })
    }

    @Test
    fun aLongPauseOrAChapterStartsAParagraph() {
        val chapters = listOf(Chapter("Intro", 0.0), Chapter("Billing", 4.0))
        val text =
            TranscriptText.of(
                cues(0.0 to "One.", 1.0 to "Two.", 4.0 to "Three.", 20.0 to "Four."),
                chapters,
            )

        assertEquals(listOf("One. Two.", "Three.", "Four."), text.paragraphs.map { it.text })
        assertEquals(listOf("Intro", "Billing", null), text.paragraphs.map { it.heading })
    }

    @Test
    fun sentencesKnowWhereTheySitInTheirParagraph() {
        val text =
            TranscriptText.of(cues(0.0 to "One.", 1.0 to "Two.", 2.0 to "これは。", 3.0 to "はい。"))
        val paragraph = text.paragraphs.single()

        assertEquals("One. Two. これは。はい。", paragraph.text)
        for (sentence in paragraph.sentences) {
            assertEquals(sentence.text, paragraph.text.substring(sentence.range))
        }
        assertEquals("Two.", paragraph.sentenceAt(6).text)
        assertEquals("One.", paragraph.sentenceAt(4).text)
    }

    @Test
    fun theSpokenSentenceStaysMarkedUntilTheNextOne() {
        val text = TranscriptText.of(cues(1.0 to "One.", 5.0 to "Two."))

        assertNull(text.sentenceAt(0.5))
        assertEquals("One.", text.sentenceAt(1.0)?.text)
        assertEquals("One.", text.sentenceAt(4.9)?.text)
        assertEquals("Two.", text.sentenceAt(900.0)?.text)
        assertNull(TranscriptText.of(emptyList()).sentenceAt(1.0))
    }

    @Test
    fun wordsWithoutPunctuationStillBreak() {
        val run =
            (0 until 200).map { TranscriptCue(it, it.toDouble(), it + 0.9, "word number $it") }
        val text = TranscriptText.of(run)

        assertTrue(text.sentences.all { it.text.length <= 261 })
        assertTrue(text.paragraphs.size > 5)
        assertEquals(
            run.joinToString(" ") { it.text },
            text.sentences.joinToString(" ") { it.text },
        )
    }

    @Test
    fun searchIgnoresCaseAndAccentsAndSaysWhereItMatched() {
        val text =
            TranscriptText.of(
                cues(
                    0.0 to "The Café opens at nine, a real cafe.",
                    1.0 to "Zoom handles are new.",
                    2.0 to "Re\u0301sume\u0301 the timeline.",
                )
            )

        val match = text.search(" CAFE ").single()
        assertEquals(listOf("Café", "cafe"), match.ranges.map { match.sentence.text.substring(it) })
        assertEquals(listOf(2), text.search("resume").map { it.sentence.index })
        assertEquals(listOf(1), text.search("zoom HAND").map { it.sentence.index })
        assertTrue(text.search("pricing").isEmpty())
        assertTrue(text.search("  ").isEmpty())
    }

    @Test
    fun copyingKeepsParagraphsAndCanCarryTimes() {
        val text = TranscriptText.of(cues(0.0 to "One.", 1.0 to "Two.", 70.0 to "Three."))

        assertEquals("One. Two.\n\nThree.", text.plain())
        assertEquals("[0:00] One. Two.\n\n[1:10] Three.", text.timed())
        assertEquals("[0:01] Two.\n\n[1:10] Three.", text.timed(1..2))
        assertEquals("Two.", text.plain(1..1))
        assertEquals("", TranscriptText.of(emptyList()).timed())
    }

    @Test
    fun aSummaryLeadsWithItsFirstSentenceAndSplitsTheRest() {
        val long = "A sentence of about sixty characters that says one more thing."
        val blocks =
            SummaryText.blocks("I redesign the editor. " + List(6) { long }.joinToString(" "))

        assertEquals(SummaryBlock.Lead("I redesign the editor."), blocks.first())
        assertEquals(3, blocks.size)
        assertTrue(blocks.drop(1).all { it is SummaryBlock.Body && it.text.length <= 260 })
    }

    @Test
    fun aSummaryKeepsItsHeadingsAndBullets() {
        assertEquals(
            listOf(
                SummaryBlock.Lead("**Part 1:** Pricing changes in May."),
                SummaryBlock.Heading("Key points"),
                SummaryBlock.Bullet("Seats are *monthly*"),
                SummaryBlock.Bullet("Plans stay"),
                SummaryBlock.Heading("Next"),
                SummaryBlock.Body("Tell Sam."),
            ),
            SummaryText.blocks(
                "**Part 1:** Pricing changes in May.\n\n**Key points:**\n- Seats are *monthly*\n2. Plans stay\n## Next\nTell Sam."
            ),
        )
        assertTrue(SummaryText.blocks(" \n ").isEmpty())
    }

    @Test
    fun aLongThreadShowsTwoRepliesUntilItIsOpened() {
        fun comment(id: String, parent: String? = null) =
            CapComment(
                id,
                "cap",
                CommentKind.TEXT,
                id,
                null,
                parent,
                java.time.Instant.EPOCH,
                java.time.Instant.EPOCH,
                CommentAuthor("a", "A", null),
            )
        val thread = CommentThread(comment("c"), (1..5).map { comment("r$it", "c") })
        val short = CommentThread(comment("d"), (1..3).map { comment("s$it", "d") })

        assertEquals(
            listOf("c", "r1", "r2", "more-c", "answer-c", "d", "s1", "s2", "s3", "answer-d"),
            Discussion.rows(listOf(thread, short), emptySet()).map { it.key },
        )
        val open = Discussion.rows(listOf(thread), setOf("c"))
        assertEquals(listOf("c", "r1", "r2", "r3", "r4", "r5", "answer-c"), open.map { it.key })
        assertEquals(
            listOf(true, true, true, true, false),
            open.filterIsInstance<DiscussionRow.Reply>().map { it.continues },
        )
    }
}
