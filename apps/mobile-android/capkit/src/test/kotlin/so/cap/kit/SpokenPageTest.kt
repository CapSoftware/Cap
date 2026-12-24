package so.cap.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class SpokenPageTest {
    private fun word(text: String, start: Double, end: Double) = SpokenWord(text, start, end, 0.9)

    private fun page(
        vararg words: SpokenWord,
        silences: List<EditRange> = emptyList(),
        duration: Double = 10.0,
    ) = SpokenPage.build(words.toList(), silences, duration)

    private val sentence =
        page(
            word("So", 0.5, 0.8),
            word("um", 0.9, 1.2),
            word("this", 1.5, 1.8),
            word("is", 1.8, 2.0),
            word("it.", 2.0, 2.4),
        )

    private fun SpokenPage.kept(cuts: List<EditRange>): EditTimeline =
        project(duration).cutting(cuts).timeline

    private fun project(duration: Double) =
        StudioProject("id", "Title", 0, StudioRecording(duration, StudioTrack(1080, 2340)))

    private val SpokenPage.nothingGone
        get() = BooleanArray(tokens.size)

    @Test
    fun aCutLeavesTheWordsAroundItWhole() {
        val cut = checkNotNull(sentence.cut(1..1, sentence.nothingGone))

        assertTrue(cut.toString(), cut.start in 0.8..0.9)
        assertTrue(cut.toString(), cut.end in 1.2..1.5)
    }

    @Test
    fun wordsThatTouchAreCutExactlyWhereTheyMeet() {
        assertEquals(EditRange(1.8, 2.0), sentence.cut(3..3, sentence.nothingGone))
    }

    @Test
    fun aCutKeepsOneBreathOfTheTwoPausesAroundIt() {
        val page = page(word("one", 1.0, 1.4), word("two", 2.0, 2.4), word("three", 3.0, 3.4))

        val cut = checkNotNull(page.cut(1..1, page.nothingGone))

        assertEquals(SpokenPage.REST, (cut.start - 1.4) + (3.0 - cut.end), 1e-9)
    }

    @Test
    fun cuttingTheFirstOrLastWordTakesTheShortSilenceAtTheEdgeToo() {
        val page = page(word("one", 0.2, 0.6), word("two", 0.8, 1.2), duration = 1.4)

        assertEquals(0.0, page.cut(0..0, page.nothingGone)!!.start, 0.0)
        assertEquals(1.4, page.cut(1..1, page.nothingGone)!!.end, 0.0)
    }

    @Test
    fun cuttingTheFirstWordAfterALongQuietStartKeepsTheQuiet() {
        val page = page(word("one", 5.0, 5.4), word("two", 5.6, 6.0))

        assertEquals(4.94, page.cut(0..0, page.nothingGone)!!.start, 1e-9)
    }

    @Test
    fun aCutNextToWordsAlreadyGoneReachesPastThem() {
        val gone = booleanArrayOf(false, true, false, false, false)

        val cut = checkNotNull(sentence.cut(2..2, gone))

        assertTrue(cut.toString(), cut.start in 0.8..1.5)
        assertEquals(1.8, cut.end, 1e-9)
    }

    @Test
    fun aWordWithoutATimeCanOnlyGoWhenItsNeighboursLeaveAShortGapForIt() {
        val placed = page(word("so", 0.5, 0.8), word("um", 1.0, 1.0), word("this", 1.4, 1.8))
        val lost = page(word("so", 0.5, 0.8), word("um", 1.0, 1.0), word("this", 4.4, 4.8))

        val cut = checkNotNull(placed.cut(1..1, placed.nothingGone))
        assertTrue(cut.toString(), cut.start >= 0.8 && cut.end <= 1.4)
        assertNull(lost.cut(1..1, lost.nothingGone))
        assertEquals(emptyList<IntRange>(), lost.fillers(lost.nothingGone))
    }

    @Test
    fun cuttingTheSameWordTwiceInARowOnlyTakesTheOneChosen() {
        val page = page(word("the", 1.0, 1.2), word("the", 1.3, 1.5), word("end", 1.6, 2.0))

        val kept = page.kept(page.plan(listOf(0..0), page.nothingGone))

        assertEquals(listOf(true, false, false), page.gone(kept).toList())
    }

    @Test
    fun aShortWordBetweenTwoCutsIsKeptLongEnoughToHear() {
        val page =
            page(
                word("um", 1.0, 1.3),
                word("I", 1.32, 1.4),
                word("um", 1.42, 1.8),
                word("went", 2.0, 2.4),
            )

        val cuts = page.plan(listOf(0..0, 2..2), page.nothingGone)

        assertEquals(2, cuts.size)
        assertTrue(cuts[1].start - cuts[0].end >= SpokenPage.SHORTEST_KEPT - 1e-9)
        assertEquals(listOf(true, false, true, false), page.gone(page.kept(cuts)).toList())
    }

    @Test
    fun whatIsGoneFollowsTheClipsWhateverMadeThem() {
        val clips = listOf(EditRange(1.4, 1.85), EditRange(2.0, 10.0))

        assertEquals(
            listOf(true, true, false, true, false),
            sentence.gone(EditTimeline(10.0, clips)).toList(),
        )
    }

    @Test
    fun aWordTheClipEdgeRunsThroughStaysWhenMostOfItIsHeard() {
        val mostly = EditTimeline(10.0, listOf(EditRange(1.55, 10.0)))
        val barely = EditTimeline(10.0, listOf(EditRange(1.75, 10.0)))

        assertEquals(false, sentence.gone(mostly)[2])
        assertEquals(true, sentence.gone(barely)[2])
    }

    @Test
    fun bringingWordsBackFillsTheGapUpToTheWordsThatStayed() {
        val gone = booleanArrayOf(false, true, true, false, false)

        assertEquals(1..2, sentence.goneRun(2, gone))
        assertEquals(EditRange(0.8, 1.8), sentence.restoring(1..2, gone))
    }

    @Test
    fun aLongPauseIsATokenAndKeepsABreathAtEachEnd() {
        val page =
            page(
                word("one", 1.0, 1.4),
                word("two", 5.0, 5.4),
                silences = listOf(EditRange(1.6, 4.8)),
            )

        assertEquals(1, page.pauses(page.nothingGone).size)
        val pause = page.tokens[1]
        assertEquals(PageToken.Kind.PAUSE, pause.kind)
        assertEquals(1.7, pause.start, 1e-9)
        assertEquals(4.7, pause.end, 1e-9)
        val cut = page.plan(page.pauses(page.nothingGone), page.nothingGone).single()
        assertEquals(EditRange(pause.start, pause.end), cut)
    }

    @Test
    fun aVideoWithNothingToRemoveOffersNothing() {
        val page = page(word("All", 0.5, 0.8), word("good.", 0.8, 1.2))

        assertEquals(emptyList<IntRange>(), page.fillers(page.nothingGone))
        assertEquals(emptyList<IntRange>(), page.pauses(page.nothingGone))
    }

    @Test
    fun fillersAlreadyCutAreNotCountedAgain() {
        assertEquals(listOf(1..1), sentence.fillers(sentence.nothingGone))
        assertEquals(
            emptyList<IntRange>(),
            sentence.fillers(sentence.gone(sentence.kept(listOf(EditRange(0.85, 1.4))))),
        )
    }

    @Test
    fun speechThatIsNotReadYetIsShownButCannotBeCut() {
        val page =
            SpokenPage.build(
                listOf(word("one", 0.5, 0.8)),
                emptyList(),
                10.0,
                speech = listOf(EditRange(0.5, 0.8), EditRange(1.0, 1.4), EditRange(2.0, 2.6)),
                heardUntil = 1.2,
            )

        assertEquals(
            listOf(PageToken.Kind.WORD, PageToken.Kind.SPEECH, PageToken.Kind.SPEECH),
            page.tokens.map { it.kind },
        )
        assertEquals(1.2, page.tokens[1].start, 1e-9)
        assertNull(page.cut(1..2, page.nothingGone))
    }

    @Test
    fun theWordAtATimeIsTheLastOneThatStarted() {
        assertEquals(0, sentence.at(0.0))
        assertEquals(1, sentence.at(1.3))
        assertEquals(4, sentence.at(9.0))
        assertNull(page().at(1.0))
    }

    @Test
    fun searchFindsPhrasesWhateverTheirCaseAccentsOrPunctuation() {
        val page =
            page(
                word("Voilà,", 0.0, 0.5),
                word("a", 0.5, 0.6),
                word("Café.", 0.6, 1.0),
                word("A", 1.0, 1.1),
                word("cafe", 1.1, 1.5),
            )

        assertEquals(listOf(0..0), page.search("voila"))
        assertEquals(listOf(1..2, 3..4), page.search("A cafe"))
        assertEquals(listOf(2..2, 4..4), page.search("caf"))
        assertEquals(emptyList<IntRange>(), page.search("  "))
        assertEquals(emptyList<IntRange>(), page.search("tea"))
    }

    @Test
    fun textWithoutSpacesIsSearchedAndCopiedWithoutThem() {
        val page = page(word("今日", 0.0, 0.5), word("は", 0.5, 0.7), word("天気", 0.7, 1.2))

        assertEquals(listOf(1..2), page.search("は天"))
        assertEquals("今日は天気", page.text(0..2))
    }

    @Test
    fun rightToLeftTextIsSearchedAsItIsRead() {
        val page = page(word("שלום", 0.0, 0.5), word("לכולם", 0.6, 1.0))

        assertEquals(listOf(0..1), page.search("שלום ל"))
        assertEquals("שלום לכולם", page.text(0..1))
        assertEquals(Script.Direction.RIGHT_TO_LEFT, Script.direction("שלום"))
        assertEquals(Script.Direction.RIGHT_TO_LEFT, Script.direction("سلام"))
        assertEquals(Script.Direction.NEUTRAL, Script.direction("2026."))
    }

    @Test
    fun paragraphsBreakAtSentencesOnceTheyAreLong() {
        val words =
            List(200) { word(if (it % 10 == 9) "end." else "word", it * 0.4, it * 0.4 + 0.3) }
        val page = SpokenPage.build(words, emptyList(), 80.0)

        assertEquals(4, page.paragraphs.size)
        assertEquals(0..49, page.paragraphs[0])
        assertEquals(
            page.tokens.indices,
            page.paragraphs.first().first..page.paragraphs.last().last,
        )
        assertEquals(1, page.paragraphOf(50))
    }

    @Test
    fun anUnbrokenStreamOfWordsStillGetsParagraphs() {
        val words = List(200) { word("word", it * 0.3, it * 0.3 + 0.3) }

        assertEquals(3, SpokenPage.build(words, emptyList(), 60.0).paragraphs.size)
    }

    @Test
    fun aFixChangesTheTextAndNothingElse() {
        val words = listOf(word("the", 1.0, 1.2), word("cap", 1.3, 1.6), word("cap", 2.0, 2.4))

        val fixed = words.fixedWith(listOf(WordFix(1.3, "cap", "Cap")))

        assertEquals(listOf("the", "Cap", "cap"), fixed.map { it.text })
        assertEquals(words.map { it.start to it.end }, fixed.map { it.start to it.end })
        assertEquals(words, words.fixedWith(listOf(WordFix(1.3, "gap", "Cap"))))
    }

    @Test
    fun aFixedFillerIsNoLongerAFiller() {
        val words = listOf(word("um", 1.0, 1.2))

        assertEquals(false, words.fixedWith(listOf(WordFix(1.0, "um", "Tom"))).single().filler)
    }

    @Test
    fun aFixKeepsWhatWasSaidSoItCanBeFixedAgain() {
        val words = listOf(word("cap,", 1.0, 1.2), word("the", 1.3, 1.4), word("Cap", 1.5, 1.8))
        val page = SpokenPage.build(words, emptyList(), 10.0)

        val once = page.fixing(0, " Kap ", everywhere = false, emptyList())
        assertEquals(listOf(WordFix(1.0, "cap,", "Kap,")), once)

        val fixed = SpokenPage.build(words, emptyList(), 10.0, fixes = once)
        assertEquals("Kap,", fixed.tokens[0].text)
        assertEquals(1.0 to 1.2, fixed.tokens[0].start to fixed.tokens[0].end)
        assertEquals(
            listOf(WordFix(1.0, "cap,", "Cape?")),
            fixed.fixing(0, "Cape?", everywhere = false, once),
        )
        assertEquals(emptyList<WordFix>(), fixed.fixing(0, "cap,", everywhere = false, once))
        assertEquals(once, fixed.fixing(0, "  ", everywhere = false, once))
    }

    @Test
    fun aWordIsWrittenWithoutThePunctuationAroundIt() {
        val bare = listOf("everyone,", "“Cap.”", "C++,", "don't", "50%", "¿qué?", "...")

        assertEquals(
            listOf("everyone", "Cap", "C++", "don't", "50%", "qué", "..."),
            bare.map(SpokenPage::bare),
        )
        assertEquals(
            "C++,",
            page(word("sea,", 1.0, 1.4)).fixing(0, "C++", false, emptyList()).single().text,
        )
    }

    @Test
    fun aRepeatedWordIsFixedEverywhereAndKeepsItsPunctuation() {
        val page =
            page(
                word("Hotel", 0.0, 0.4),
                word("cap.", 0.5, 0.8),
                word("\"Cap,", 1.0, 1.3),
                word("caps", 1.4, 1.8),
                word("cap", 2.0, 2.3),
            )

        assertEquals(listOf(1, 2, 4), page.sameWords(4))
        assertEquals(
            listOf("Kap.", "\"Kap,", "Kap"),
            page.fixing(4, "Kap", everywhere = true, emptyList()).map { it.text },
        )
    }

    @Test
    fun cutsAndBringingBackMeetAgainWithoutASeam() {
        val whole = project(sentence.duration)
        val nothing = sentence.nothingGone
        val first = whole.cutting(sentence.plan(listOf(1..1), nothing))
        val gone = sentence.gone(first.timeline)
        val second = first.cutting(sentence.plan(listOf(2..3), gone))
        val both = sentence.gone(second.timeline)
        assertEquals(listOf(1, 2, 3), both.indices.filter { both[it] })

        val back = second.restoring(sentence.restoring(sentence.goneRun(2, both), both))

        assertEquals(whole.clips, back.clips)
    }
}
